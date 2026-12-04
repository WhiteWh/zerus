// Broker commands: serve, publish, access, connection, job, pull and status.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"reflect"
	"regexp"
	"runtime/debug"
	"sort"
	"strconv"
	"strings"
	"time"

	d "github.com/folbricht/desync"
)

const brokerUsage = `hgs-executor broker commands (see services/artifact-executor/README.md):
  broker-serve CONFIG                         serve admitted clients until stopped
  broker-publish CONFIG OUTPUT [LABEL=VALUE]  publish the output folder as a new generation
  broker-confirm CONFIG OUTPUT GENERATION     let clients pull a generation held for its little reuse
  broker-access CONFIG add NAME FINGERPRINT [admin]
                                              admit a client key (admin: may also delete published builds)
  broker-access CONFIG revoke NAME            remove a client
  broker-access CONFIG list                   list admitted clients
  broker-connection CONFIG                    print what a client needs to connect
  broker-drop CONFIG OUTPUT                   remove an output's generations, then clean the store
  broker-clean CONFIG                         remove unused chunks; apply the store limit
  broker-job CONFIG start NAME [KEY=VALUE]    register an outside job; prints its id
  broker-job CONFIG update ID KEY=VALUE...    report stage, part, progress or message
  broker-job CONFIG finish ID succeeded|failed [KEY=VALUE]
  broker-device CONFIG list|reserve|release|maintenance|offline|free NAME [holder= purpose= minutes=]
                                              devices tests run on; a job with device=NAME holds it
                                              for up to limit_minutes= (the device's job_limit_minutes,
                                              240 by default), then the broker ends it as failed
  broker-test CONFIG ID REPORT                finish a test job (kind=test output=... branch=...
                                              generation=...) from a JUnit XML or automation JSON report
  broker-ue CONFIG detect ROOT                module ue: suggest outputs for projects below ROOT
  broker-ue CONFIG follow ID LOG [idle=MIN] [publish=OUTPUT]
                                              module ue: follow a cook or automation log into a job
  broker-pull PULLCONFIG [status]             fetch an output into a local folder (status: how a
                                              running or the last pull of it goes)
  broker-request PULLCONFIG NAME              ask the broker for access; an admin admits it on the page
  broker-reserve PULLCONFIG DEVICE purpose=TEXT [minutes=N] [allowed_by=PERSON]
                                              hold a broker's device for this client (an agent needs
                                              allowed_by= for an ask-first device)
  broker-release PULLCONFIG DEVICE            give a held device back
  broker-status PULLCONFIG [watch]            print the broker's status (watch: redraw every 5 s)
  broker-web CLIENTCONFIG [127.0.0.1:PORT] [quiet] [parent=PID]  web page for every broker of a client configuration
                                              ({"identity", "state", "brokers": [{"name", "endpoint",
                                              "broker_fingerprint"}]}) or of one pull configuration`

func setMemoryLimit(bytes int64) { debug.SetMemoryLimit(bytes) }

func readStrictJSON(path string, limit int64, value any) error {
	f, err := os.Open(path)
	if err != nil {
		return err
	}
	defer f.Close()
	b, err := io.ReadAll(io.LimitReader(f, limit+1))
	if err != nil || int64(len(b)) > limit {
		return errors.New("configuration exceeds 1 MiB")
	}
	decoder := json.NewDecoder(bytes.NewReader(bytes.TrimPrefix(b, []byte("\xef\xbb\xbf"))))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(value); err != nil {
		var wrong *json.UnmarshalTypeError
		if errors.As(err, &wrong) && wrong.Field != "" {
			return fmt.Errorf("configuration: %q must be %s, not %s", wrong.Field, jsonShape(wrong.Type), jsonValueName(wrong.Value))
		}
		return fmt.Errorf("configuration: %w", err)
	}
	return nil
}

// jsonShape names what a configuration field takes in JSON terms.
func jsonShape(t reflect.Type) string {
	switch t.Kind() {
	case reflect.Slice, reflect.Array:
		if t.Elem().Kind() == reflect.String {
			return `a list of strings, for example ["first", "second"]`
		}
		return "a list ([...])"
	case reflect.Map, reflect.Struct, reflect.Pointer:
		return "an object ({...})"
	case reflect.String:
		return "a string"
	case reflect.Bool:
		return "true or false"
	default:
		return "a number"
	}
}

func jsonValueName(v string) string {
	switch v {
	case "array":
		return "a list"
	case "object":
		return "an object"
	case "bool":
		return "true or false"
	case "string":
		return "a string"
	default:
		return "a " + v
	}
}

func loadBrokerConfig(path string) (*BrokerConfig, error) {
	var cfg BrokerConfig
	if err := readStrictJSON(path, MiB, &cfg); err != nil {
		return nil, err
	}
	if err := cfg.normalize(); err != nil {
		return nil, err
	}
	if err := os.MkdirAll(cfg.State, 0700); err != nil {
		return nil, err
	}
	return &cfg, nil
}

func printJSON(value any) {
	encoder := json.NewEncoder(os.Stdout)
	encoder.SetIndent("", "  ")
	_ = encoder.Encode(value)
}

func keyValues(args []string) (map[string]string, error) {
	values := map[string]string{}
	for _, arg := range args {
		k, v, ok := strings.Cut(arg, "=")
		if !ok || !brokerLabel.MatchString(k) || len(v) > 200 || strings.ContainsAny(v, "\r\n\x00") {
			return nil, fmt.Errorf("expected KEY=VALUE, got %q", arg)
		}
		values[k] = v
	}
	return values, nil
}

// runBrokerCommand returns the process exit code.
func runBrokerCommand(args []string) int {
	if err := brokerCommand(args); err != nil {
		fmt.Fprintln(os.Stderr, "broker:", err)
		return 1
	}
	return 0
}

func brokerCommand(args []string) error {
	if len(args) < 2 {
		return errors.New(brokerUsage)
	}
	command, config, rest := args[0], args[1], args[2:]
	// Every broker index uses SHA-256 chunk IDs; desync checks it on reading.
	d.Digest = d.SHA256{}
	if !filepath.IsAbs(config) {
		abs, err := filepath.Abs(config)
		if err != nil {
			return err
		}
		config = abs
	}
	switch command {
	case "broker-pull":
		cfg, err := loadPullConfig(config)
		if err != nil {
			return err
		}
		if len(rest) == 1 && rest[0] == "status" {
			return printPullStatus(cfg)
		}
		if len(rest) != 0 {
			return errors.New(brokerUsage)
		}
		result, err := pullOutput(cfg, os.Stderr)
		if err != nil {
			return err
		}
		printJSON(result)
		return nil
	case "broker-reserve", "broker-release":
		cfg, err := loadPullConfig(config)
		if err != nil {
			return err
		}
		if len(rest) < 1 || !brokerName.MatchString(rest[0]) {
			return errors.New(brokerUsage)
		}
		req := map[string]any{"action": strings.TrimPrefix(command, "broker-"), "agent": true}
		for _, arg := range rest[1:] {
			key, value, ok := strings.Cut(arg, "=")
			switch {
			case ok && key == "minutes":
				n, err := strconv.Atoi(value)
				if err != nil {
					return errors.New("minutes= takes a number")
				}
				req["minutes"] = n
			case ok && (key == "purpose" || key == "allowed_by"):
				req[key] = value
			default:
				return errors.New(brokerUsage)
			}
		}
		client, err := newBrokerClient(cfg)
		if err != nil {
			return err
		}
		body, _ := json.Marshal(req)
		resp, err := client.do(http.MethodPost, "/broker/v1/devices/"+rest[0], bytes.NewReader(body), map[string]string{"Content-Type": "application/json"})
		if err != nil {
			return err
		}
		defer resp.Body.Close()
		_, err = io.Copy(os.Stdout, io.LimitReader(resp.Body, 64*1024))
		return err
	case "broker-request":
		cfg, err := loadPullConfig(config)
		if err != nil {
			return err
		}
		if len(rest) != 1 {
			return errors.New(brokerUsage)
		}
		client, err := newBrokerClient(cfg)
		if err != nil {
			return err
		}
		body, _ := json.Marshal(map[string]string{"name": rest[0]})
		resp, err := client.do(http.MethodPost, "/broker/v1/access-request", bytes.NewReader(body), map[string]string{"Content-Type": "application/json"})
		if err != nil {
			return err
		}
		defer resp.Body.Close()
		_, err = io.Copy(os.Stdout, io.LimitReader(resp.Body, 4096))
		return err
	case "broker-status":
		cfg, err := loadPullConfig(config)
		if err != nil {
			return err
		}
		client, err := newBrokerClient(cfg)
		if err != nil {
			return err
		}
		if len(rest) == 1 && rest[0] == "watch" {
			return watchStatus(client, 5*time.Second)
		}
		if len(rest) == 1 && rest[0] == "text" {
			s, err := fetchStatus(client)
			if err != nil {
				return err
			}
			renderStatus(os.Stdout, s)
			return nil
		}
		var status json.RawMessage
		if err := client.getJSON("/broker/v1/status", &status); err != nil {
			return err
		}
		var pretty bytes.Buffer
		_ = json.Indent(&pretty, status, "", "  ")
		fmt.Println(pretty.String())
		return nil
	}
	if command == "broker-web" {
		address := "127.0.0.1:7451"
		var ready func(string)
		embedded := false
		for _, arg := range rest {
			if arg == "quiet" {
				// A start-up task: print the address, open no browser.
				ready = func(string) {}
			} else if pid, ok := strings.CutPrefix(arg, "parent="); ok {
				// Started by Zerus: end with it.
				n, err := strconv.Atoi(pid)
				if err != nil || n <= 0 {
					return errors.New("parent= takes a process ID")
				}
				ready = func(string) {}
				embedded = true
				go endWithParent(n)
			} else {
				address = arg
			}
		}
		return serveView(config, address, ready, embedded)
	}
	cfg, err := loadBrokerConfig(config)
	if err != nil {
		return err
	}
	switch command {
	case "broker-ue":
		return ueCommandLine(cfg, rest)
	case "broker-serve":
		if len(rest) != 0 {
			return errors.New(brokerUsage)
		}
		ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
		defer stop()
		return serveBrokerUntil(ctx, cfg, func(addresses []string) {
			fmt.Fprintln(os.Stderr, "broker serving on", strings.Join(addresses, " "))
		})
	case "broker-publish":
		if len(rest) < 1 {
			return errors.New(brokerUsage)
		}
		labels, err := keyValues(rest[1:])
		if err != nil {
			return err
		}
		result, err := publishOutputLog(cfg, rest[0], labels, os.Stderr)
		if err != nil {
			return err
		}
		if result.Held != "" {
			result.Confirm = fmt.Sprintf("broker-confirm %q %s %s", config, result.Output, result.Generation)
			fmt.Fprintf(os.Stderr, "%s held %s %s; once it is right: %s\n", utcNow(), result.Output, result.Generation, result.Confirm)
			// The other outputs of its set are published as usual: clients
			// keep the previous complete set until this one is confirmed.
		}
		printJSON(result)
		return nil
	case "broker-confirm":
		if len(rest) != 2 || !brokerName.MatchString(rest[0]) || !validGenerationID(rest[1]) {
			return errors.New(brokerUsage)
		}
		store, err := newBrokerStore(cfg)
		if err != nil {
			return err
		}
		g, err := store.generation(rest[0], rest[1])
		if err != nil {
			return err
		}
		if g.State != "held" {
			return fmt.Errorf("generation %s is %s, not held", g.ID, g.State)
		}
		if err := os.Remove(filepath.Join(store.generationDir(rest[0], rest[1]), "held.json")); err != nil {
			return err
		}
		sets := labelPeers(store, cfg, rest[0], g)
		for _, line := range sets {
			fmt.Fprintf(os.Stderr, "%s set %s\n", utcNow(), line)
		}
		printJSON(map[string]any{"output": rest[0], "generation": rest[1], "state": "ready", "was_held": g.Held, "sets": sets})
		return nil
	case "broker-drop", "broker-clean":
		if (command == "broker-drop") != (len(rest) == 1) || (len(rest) == 1 && !brokerName.MatchString(rest[0])) {
			return errors.New(brokerUsage)
		}
		unlock, err := storeLock(cfg, "", os.Stderr)
		if err != nil {
			return err
		}
		defer unlock()
		store, err := newBrokerStore(cfg)
		if err != nil {
			return err
		}
		removed := 0
		if command == "broker-drop" {
			list, _ := store.generations(rest[0])
			for _, g := range list {
				if dropGeneration(store, rest[0], g.ID) {
					removed++
				}
			}
			os.RemoveAll(store.outputDir(rest[0]))
		}
		dropped, total, err := cleanStore(cfg, store)
		if err != nil {
			return err
		}
		printJSON(map[string]any{"removed_generations": removed + dropped, "store_size": gb(total)})
		return nil
	case "broker-access":
		clients, err := accessCommand(cfg, rest)
		if err != nil {
			return err
		}
		printJSON(clients)
		return nil
	case "broker-connection":
		if cfg.Identity == "" {
			return errors.New("broker configuration names no identity")
		}
		_, fingerprint, err := loadIdentity(cfg.Identity)
		if err != nil {
			return err
		}
		endpoints := []string{}
		for _, address := range cfg.Listen {
			endpoints = append(endpoints, "https://"+address)
		}
		printJSON(map[string]any{"endpoints": endpoints, "broker_fingerprint": fingerprint,
			"outputs": outputNames(cfg)})
		return nil
	case "broker-job":
		return jobCommand(cfg, rest)
	case "broker-test":
		return testCommand(cfg, rest)
	case "broker-device":
		return deviceCommand(cfg, rest)
	}
	return errors.New(brokerUsage)
}

func outputNames(cfg *BrokerConfig) []string {
	names := []string{}
	for _, o := range cfg.Outputs {
		names = append(names, o.Name)
	}
	return names
}

// accessCommand adds, revokes or lists admitted clients.
func accessCommand(cfg *BrokerConfig, args []string) (brokerClients, error) {
	if len(args) > 0 && args[0] != "list" {
		unlock, err := clientsLock(cfg)
		if err != nil {
			return brokerClients{}, err
		}
		defer unlock()
	}
	return changeClients(cfg, args, "")
}

// changeClients applies an add, revoke or list to the client list; the caller
// holds clientsLock for a change. With refuseName an add fails when another
// key already uses the name, or when the key is already admitted.
func changeClients(cfg *BrokerConfig, args []string, refuseName string) (brokerClients, error) {
	clients, err := loadClients(cfg)
	if err != nil {
		return clients, err
	}
	switch {
	case (len(args) == 3 || (len(args) == 4 && args[3] == "admin")) && args[0] == "add":
		name, fingerprint := args[1], strings.ToLower(args[2])
		admin := len(args) == 4
		if !brokerName.MatchString(name) || !validHex(fingerprint, 32) {
			return clients, errors.New("add takes a NAME and a 64-hex certificate fingerprint")
		}
		if refuseName != "" {
			for _, c := range clients.Clients {
				if c.Fingerprint == fingerprint {
					return clients, errAlreadyAdmitted
				}
				if c.Name == name {
					return clients, errNameTaken
				}
			}
		}
		kept := clients.Clients[:0]
		for _, c := range clients.Clients {
			if c.Name != name && c.Fingerprint != fingerprint {
				kept = append(kept, c)
			}
		}
		clients.Clients = append(kept, BrokerClient{Name: name, Fingerprint: fingerprint, Added: time.Now().UTC().Format(time.RFC3339), Admin: admin})
		// A request of that key is answered.
		_ = dropRequest(cfg, fingerprint)
	case len(args) == 2 && args[0] == "revoke":
		kept := clients.Clients[:0]
		found := false
		for _, c := range clients.Clients {
			if c.Name == args[1] {
				found = true
				continue
			}
			kept = append(kept, c)
		}
		if !found {
			return clients, fmt.Errorf("no client named %q", args[1])
		}
		clients.Clients = kept
	case len(args) == 1 && args[0] == "list":
		return clients, nil
	default:
		return clients, errors.New(brokerUsage)
	}
	sort.Slice(clients.Clients, func(i, j int) bool { return clients.Clients[i].Name < clients.Clients[j].Name })
	return clients, writeJSONFile(clientsPath(cfg), clients)
}

// ---- outside jobs ----

type BrokerJob struct {
	ID       string            `json:"id"`
	Name     string            `json:"name"`
	State    string            `json:"state"`
	Started  string            `json:"started"`
	Updated  string            `json:"updated"`
	Finished string            `json:"finished,omitempty"`
	Fields   map[string]string `json:"fields,omitempty"`
	// Failures names failed tests of a test run (at most 50).
	Failures []string `json:"failures,omitempty"`
}

var jobID = regexp.MustCompile(`^[0-9a-f]{16}-[0-9a-f]{8}$`)

func jobsDir(cfg *BrokerConfig) string { return filepath.Join(cfg.State, "jobs") }

func readJobs(cfg *BrokerConfig, limit int) []BrokerJob {
	entries, err := os.ReadDir(jobsDir(cfg))
	jobs := []BrokerJob{}
	if err != nil {
		return jobs
	}
	names := []string{}
	for _, e := range entries {
		if strings.HasSuffix(e.Name(), ".json") && jobID.MatchString(strings.TrimSuffix(e.Name(), ".json")) {
			names = append(names, e.Name())
		}
	}
	sort.Sort(sort.Reverse(sort.StringSlice(names)))
	for _, name := range names {
		if len(jobs) >= limit {
			break
		}
		var j BrokerJob
		if readJSONFile(filepath.Join(jobsDir(cfg), name), 64*1024, &j) == nil {
			jobs = append(jobs, j)
		}
	}
	return jobs
}

func jobCommand(cfg *BrokerConfig, args []string) error {
	if err := os.MkdirAll(jobsDir(cfg), 0700); err != nil {
		return err
	}
	now := time.Now().UTC().Format(time.RFC3339)
	switch {
	case len(args) >= 2 && args[0] == "start":
		if !brokerName.MatchString(args[1]) {
			return errors.New("a job name is 1..64 letters, digits, dot, dash or underscore")
		}
		fields, err := keyValues(args[2:])
		if err != nil {
			return err
		}
		if err := checkLimitField(fields); err != nil {
			return err
		}
		id, err := newGenerationID(time.Now())
		if err != nil {
			return err
		}
		// The expected end comes from earlier successful runs of the same job.
		if fields["expected_end"] == "" {
			if m, err := strconv.Atoi(fields["expected_minutes"]); err == nil && m > 0 {
				fields["expected_end"] = time.Now().Add(time.Duration(m) * time.Minute).UTC().Format(time.RFC3339)
			} else if d := expectedDuration(cfg, args[1]); d > 0 {
				fields["expected_end"] = time.Now().Add(d).UTC().Format(time.RFC3339)
			}
		}
		j := BrokerJob{ID: id, Name: args[1], State: "running", Started: now, Updated: now, Fields: fields}
		if err := writeJSONFile(filepath.Join(jobsDir(cfg), id+".json"), j); err != nil {
			return err
		}
		// A job on a device holds it; a device someone else holds stops the job.
		if err := jobTakesDevice(cfg, id, args[1], fields); err != nil {
			j.State, j.Finished = "failed", now
			j.Fields["message"] = "not started: " + err.Error()
			_ = writeJSONFile(filepath.Join(jobsDir(cfg), id+".json"), j)
			return err
		}
		pruneJobs(cfg, 500)
		fmt.Println(id)
		return nil
	case len(args) >= 2 && (args[0] == "update" || args[0] == "finish"):
		if !jobID.MatchString(args[1]) {
			return errors.New("unknown job id")
		}
		path := filepath.Join(jobsDir(cfg), args[1]+".json")
		var j BrokerJob
		if err := readJSONFile(path, 64*1024, &j); err != nil {
			return errors.New("unknown job id")
		}
		rest := args[2:]
		if args[0] == "finish" {
			if len(rest) < 1 || (rest[0] != "succeeded" && rest[0] != "failed") {
				return errors.New("finish takes succeeded or failed")
			}
			j.State, j.Finished = rest[0], now
			rest = rest[1:]
		}
		fields, err := keyValues(rest)
		if err != nil {
			return err
		}
		// A running job may move its own limit (limit_minutes counts from its start).
		if err := checkLimitField(fields); err != nil {
			return err
		}
		if j.Fields == nil {
			j.Fields = map[string]string{}
		}
		for k, v := range fields {
			j.Fields[k] = v
		}
		if len(j.Fields) > 32 {
			return errors.New("a job keeps up to 32 fields")
		}
		j.Updated = now
		if err := writeJSONFile(path, j); err != nil {
			return err
		}
		if j.Finished != "" {
			jobFreesDevice(cfg, j)
		}
		return nil
	}
	return errors.New(brokerUsage)
}

func pruneJobs(cfg *BrokerConfig, keep int) {
	entries, err := os.ReadDir(jobsDir(cfg))
	if err != nil || len(entries) <= keep {
		return
	}
	names := []string{}
	for _, e := range entries {
		names = append(names, e.Name())
	}
	sort.Strings(names)
	for _, name := range names[:len(names)-keep] {
		os.Remove(filepath.Join(jobsDir(cfg), name))
	}
}
