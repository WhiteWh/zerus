// Broker client: compare local files with a published generation and fetch
// only what differs. A changed file is rebuilt in place with desync, its own
// old bytes as the seed; a small or unrelated file travels whole.
package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"hash"
	"io"
	"io/fs"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	d "github.com/folbricht/desync"
)

type BrokerPullConfig struct {
	Identity   string `json:"identity"`
	Endpoint   string `json:"endpoint"`
	Broker     string `json:"broker_fingerprint"`
	Output     string `json:"output"`
	Generation string `json:"generation,omitempty"`
	// Branch picks the newest ready generation built from this branch.
	Branch      string   `json:"branch,omitempty"`
	Parts       []string `json:"parts,omitempty"`
	Destination string   `json:"destination"`
	State       string   `json:"state"`
	RemoveExtra bool     `json:"remove_extra,omitempty"`
	Full        bool     `json:"full,omitempty"`
	StashBytes  int64    `json:"stash_bytes,omitempty"`
	// Parallel transfers (1..16, default 4): a relayed, high-latency link
	// moves more with several streams.
	Parallel int `json:"parallel,omitempty"`
	ReadIdle int `json:"read_idle_seconds,omitempty"`
	// SeedFrom lists local folders with earlier builds (for example the
	// destination of another output). A file missing from the destination
	// is built from a file there with the same relative path or name, so
	// only its changed chunks travel; the seed is only read.
	SeedFrom []string `json:"seed_from,omitempty"`
	// Set pulls other outputs with this one, from the generations that
	// carry the same value of a label (code and the data built with it).
	Set *BrokerPullSet `json:"set,omitempty"`
	// AfterPull is a command (program and arguments) run in the
	// destination once everything pulled, for example a packager that
	// builds a local package from the pulled files; AfterPullMinutes
	// bounds it (default 120).
	AfterPull        []string `json:"after_pull,omitempty"`
	AfterPullMinutes int      `json:"after_pull_minutes,omitempty"`
}

func loadPullConfig(path string) (*BrokerPullConfig, error) {
	var cfg BrokerPullConfig
	if err := readStrictJSON(path, MiB, &cfg); err != nil {
		return nil, err
	}
	if !validHex(cfg.Broker, 32) {
		return nil, errors.New("broker_fingerprint must be the broker's 64-hex certificate fingerprint")
	}
	if cfg.Output != "" && !brokerName.MatchString(cfg.Output) {
		return nil, errors.New("output name is invalid")
	}
	if cfg.Generation != "" && !validGenerationID(cfg.Generation) {
		return nil, errors.New("generation id is invalid")
	}
	if cfg.StashBytes == 0 {
		cfg.StashBytes = 256 * MiB
	}
	if cfg.Parallel == 0 {
		cfg.Parallel = 4
	}
	if cfg.Parallel < 1 || cfg.Parallel > 16 {
		return nil, errors.New("parallel is 1..16")
	}
	if cfg.StashBytes < 0 {
		return nil, errors.New("stash_bytes must be positive")
	}
	if cfg.RemoveExtra && len(cfg.Parts) > 0 {
		return nil, errors.New("remove_extra applies to a whole output, not to parts")
	}
	if err := cfg.checkSetAndAfterPull(); err != nil {
		return nil, err
	}
	return &cfg, nil
}

type brokerClient struct {
	http *http.Client
	base string
}

func newBrokerClient(cfg *BrokerPullConfig) (*brokerClient, error) {
	u, err := url.Parse(cfg.Endpoint)
	if err != nil || u.Scheme != "https" || u.User != nil || (u.Path != "" && u.Path != "/") || u.RawQuery != "" || u.Fragment != "" {
		return nil, errors.New("endpoint must be https://ADDRESS:PORT")
	}
	if err := overlayAddress(u.Host, false); err != nil {
		return nil, fmt.Errorf("endpoint: %w", err)
	}
	idle, err := readIdleBound(cfg.ReadIdle)
	if err != nil {
		return nil, err
	}
	pair, _, err := loadIdentity(cfg.Identity)
	if err != nil {
		return nil, fmt.Errorf("client identity: %w", err)
	}
	address := u.Host
	tlsConfig := &tls.Config{MinVersion: tls.VersionTLS13, Certificates: []tls.Certificate{pair}, InsecureSkipVerify: true,
		VerifyConnection: verifyPeer(cfg.Broker, x509.ExtKeyUsageServerAuth), SessionTicketsDisabled: true}
	transport := &http.Transport{Proxy: nil, DisableCompression: true, MaxConnsPerHost: cfg.Parallel + 1, MaxIdleConnsPerHost: cfg.Parallel + 1,
		IdleConnTimeout: 30 * time.Second, MaxResponseHeaderBytes: 16384, TLSHandshakeTimeout: 10 * time.Second, TLSClientConfig: tlsConfig,
		DialContext: func(ctx context.Context, _, target string) (net.Conn, error) {
			if target != address {
				return nil, errors.New("alternate address refused")
			}
			conn, err := (&net.Dialer{Timeout: 10 * time.Second}).DialContext(ctx, "tcp", address)
			if err != nil {
				return nil, err
			}
			return newIdleConn(conn, idle), nil
		}}
	// No overall deadline: a large file may take hours over a relay; the idle
	// bound ends a silent connection.
	client := &http.Client{Transport: transport, CheckRedirect: func(*http.Request, []*http.Request) error { return errors.New("redirect refused") }}
	return &brokerClient{http: client, base: "https://" + address}, nil
}

// brokerIdle bounds one wait on the broker: for the answer to a request and
// for each read of its body. A connection that stalls (a link between sites
// that died without the operating system noticing) then breaks off as an
// interruption a pull repeats, instead of waiting forever.
var brokerIdle = 2 * time.Minute

var errStalled = fmt.Errorf("the broker sent nothing for too long: %w", errInterrupted)

// interrupted is the error of a transfer that stopped early: a stall keeps
// its own message, so the log says why the transfer was repeated.
func interrupted(err error) error {
	if err != nil && errors.Is(err, errInterrupted) {
		return err
	}
	return errInterrupted
}

// brokerRefusal is an error answer from the broker. Busy (429) and
// unavailable (503) are worth repeating; the others are not.
type brokerRefusal struct {
	status  int
	message string
}

func (e *brokerRefusal) Error() string {
	return fmt.Sprintf("broker refused (%d): %s", e.status, e.message)
}

// idleBody arms the stall timer only while a read waits, so a consumer that
// reads slowly (a browser download) is never mistaken for a stalled broker.
type idleBody struct {
	io.ReadCloser
	timer  *time.Timer
	fired  *atomic.Bool
	cancel context.CancelFunc
}

func (b *idleBody) Read(p []byte) (int, error) {
	b.timer.Reset(brokerIdle)
	n, err := b.ReadCloser.Read(p)
	b.timer.Stop()
	if err != nil && b.fired.Load() {
		err = errStalled
	}
	return n, err
}

func (b *idleBody) Close() error {
	b.timer.Stop()
	err := b.ReadCloser.Close()
	b.cancel()
	return err
}

func (c *brokerClient) do(method, path string, body io.Reader, header map[string]string) (*http.Response, error) {
	ctx, cancel := context.WithCancel(context.Background())
	req, err := http.NewRequestWithContext(ctx, method, c.base+path, body)
	if err != nil {
		cancel()
		return nil, err
	}
	for k, v := range header {
		req.Header.Set(k, v)
	}
	fired := new(atomic.Bool)
	timer := time.AfterFunc(brokerIdle, func() { fired.Store(true); cancel() })
	resp, err := c.http.Do(req)
	timer.Stop()
	if err != nil {
		cancel()
		if fired.Load() {
			return nil, errStalled
		}
		return nil, err
	}
	if resp.StatusCode >= 300 {
		defer cancel()
		defer resp.Body.Close()
		var e struct {
			Error string `json:"error"`
		}
		b, _ := io.ReadAll(io.LimitReader(resp.Body, 4096))
		_ = json.Unmarshal(b, &e)
		if e.Error == "" {
			e.Error = resp.Status
		}
		return nil, &brokerRefusal{status: resp.StatusCode, message: e.Error}
	}
	resp.Body = &idleBody{ReadCloser: resp.Body, timer: timer, fired: fired, cancel: cancel}
	return resp, nil
}

func (c *brokerClient) getJSON(path string, value any) error {
	resp, err := c.do(http.MethodGet, path, nil, nil)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	return json.NewDecoder(io.LimitReader(resp.Body, 128*MiB)).Decode(value)
}

type BrokerPulled struct {
	Output        string `json:"output"`
	Generation    string `json:"generation"`
	Branch        string `json:"branch"`
	Commit        string `json:"commit,omitempty"`
	Files         int    `json:"files"`
	Same          int    `json:"same"`
	Delta         int    `json:"delta"`
	Full          int    `json:"full"`
	Removed       int    `json:"removed"`
	ReceivedBytes int64  `json:"received_bytes"`
	ReusedBytes   int64  `json:"reused_bytes"`
	Seconds       int64  `json:"seconds"`
	// Set holds the other outputs of a set pull; AfterPull says how the
	// after_pull command went.
	Set []BrokerPulled `json:"set,omitempty"`
	// SetNote says that a newer label value exists but is not ready in
	// every output of the set, so the previous complete set was pulled.
	SetNote   string `json:"set_note,omitempty"`
	AfterPull string `json:"after_pull,omitempty"`
}

type localRecord struct {
	Size    int64  `json:"size"`
	Written int64  `json:"written"`
	SHA256  string `json:"sha256"`
}

type localState struct {
	Files map[string]localRecord `json:"files"`
}

// filetimeUnix converts a Windows FILETIME count to Unix nanoseconds.
func filetimeUnix(ft int64) int64 { return (ft - 116444736000000000) * 100 }

func hashLocal(path string) (string, error) {
	f, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer f.Close()
	h := sha256.New()
	if _, err := io.Copy(h, f); err != nil {
		return "", err
	}
	return hex.EncodeToString(h.Sum(nil)), nil
}

// PullHooks lets a caller (the web view) follow and stop a pull.
type PullHooks struct {
	// Progress receives the files done of the total and the bytes received.
	Progress func(done, total int, received int64, generation BrokerGeneration)
	// Cancel stops the pull at the next file when it returns true.
	Cancel func() bool
	// Note receives what the pull says about a transfer: what will travel
	// for a large file, and each retry.
	Note func(line string)
}

var errCancelled = errors.New("cancelled")

type puller struct {
	hooks   PullHooks
	done    int
	total   int
	mu      sync.Mutex
	jobs    chan func() error
	failed  error
	cfg     *BrokerPullConfig
	client  *brokerClient
	gen     BrokerGeneration
	prefix  string
	state   localState
	result  BrokerPulled
	log     io.Writer
	bundle  []BrokerEntry
	bundleN int64
	// wire counts the bytes received from the broker as they arrive;
	// fastest is the best rate one transfer reached (bytes a second).
	wire    atomic.Int64
	fastest atomic.Int64
	seeds   seedFinder
	// doneBytes is the size of the files done; expected the bytes to fetch
	// for the files under way, as their transfers learn it.
	doneBytes int64
	expected  atomic.Int64
	started   time.Time
}

func pullOutput(cfg *BrokerPullConfig, log io.Writer) (BrokerPulled, error) {
	return pullOutputWith(cfg, log, PullHooks{})
}

// pullOne pulls one output.
func pullOne(cfg *BrokerPullConfig, log io.Writer, hooks PullHooks) (_ BrokerPulled, err error) {
	started := time.Now()
	d.Digest = d.SHA256{}
	if err := localPath(cfg.Destination); err != nil {
		return BrokerPulled{}, fmt.Errorf("destination: %w", err)
	}
	if err := localPath(cfg.State); err != nil {
		return BrokerPulled{}, fmt.Errorf("state: %w", err)
	}
	if rel, err := filepath.Rel(cfg.Destination, cfg.State); err == nil && !strings.HasPrefix(rel, "..") {
		return BrokerPulled{}, errors.New("the state folder must be outside the destination")
	}
	if cfg.Output == "" {
		return BrokerPulled{}, errors.New("pull needs an output")
	}
	client, err := newBrokerClient(cfg)
	if err != nil {
		return BrokerPulled{}, err
	}
	p := &puller{cfg: cfg, client: client, log: log, hooks: hooks, state: localState{Files: map[string]localRecord{}}}
	for _, folder := range cfg.SeedFrom {
		if err := localPath(folder); err != nil {
			return BrokerPulled{}, fmt.Errorf("seed_from: %w", err)
		}
	}
	var list struct {
		Generations []BrokerGeneration `json:"generations"`
		Publishing  *brokerPublishing  `json:"publishing"`
	}
	if err := client.getJSON("/broker/v1/outputs/"+cfg.Output+"/generations", &list); err != nil {
		return p.result, err
	}
	var held *BrokerGeneration
	for _, g := range list.Generations {
		if cfg.Generation != "" {
			if g.ID == cfg.Generation {
				p.gen = g
				break
			}
			continue
		}
		if cfg.Branch != "" && branchOf(g) != cfg.Branch {
			continue
		}
		if g.State == "held" && held == nil {
			held = &g
		}
		if g.State == "ready" {
			p.gen = g
			break
		}
	}
	if p.gen.State == "held" {
		return p.result, fmt.Errorf("generation %s is held until the broker's admin runs broker-confirm: %s", p.gen.ID, p.gen.Held)
	}
	if p.gen.ID == "" {
		// A client waiting in a loop learns whether a publication is on its
		// way or nothing is happening.
		waiting := "; no publication of it is running"
		if list.Publishing != nil {
			waiting = fmt.Sprintf("; a publication of it has been running since %s", list.Publishing.Started)
		}
		if held != nil {
			waiting = fmt.Sprintf("; generation %s is held until the broker's admin runs broker-confirm: %s", held.ID, held.Held)
		}
		if cfg.Branch != "" {
			return p.result, fmt.Errorf("the broker has no ready generation of this output from branch %q%s", cfg.Branch, waiting)
		}
		return p.result, errors.New("the broker has no ready generation of this output" + waiting)
	}
	p.prefix = "/broker/v1/generations/" + cfg.Output + "/" + p.gen.ID
	p.result.Output, p.result.Generation = cfg.Output, p.gen.ID
	p.result.Branch, p.result.Commit = branchOf(p.gen), p.gen.Source.Commit
	p.total = p.gen.Files
	if len(cfg.Parts) > 0 {
		p.total = 0
		for _, part := range cfg.Parts {
			p.total += p.gen.Parts[part].Files
		}
	}
	p.report()
	if held != nil {
		p.note(fmt.Sprintf("the newer generation %s is held until broker-confirm (%s); pulling %s", held.ID, held.Held, p.gen.ID))
	}
	newData := ""
	if p.gen.Parent != "" && p.gen.NewBytes != nil {
		newData = fmt.Sprintf("; %s of it is new against generation %s", human(*p.gen.NewBytes), p.gen.Parent)
	}
	p.progress("%s pulling %s generation %s (published %s): %d files, %s%s", utcNow(), cfg.Output, p.gen.ID, p.gen.Created, p.total, human(p.gen.Bytes), newData)
	stopReports := make(chan struct{})
	go p.reportProgress(stopReports)
	defer close(stopReports)
	if err := os.MkdirAll(cfg.State, 0700); err != nil {
		return p.result, err
	}
	p.started = time.Now()
	p.writeStatus(nil, false)
	defer func() { p.writeStatus(err, true) }()
	if err := os.MkdirAll(cfg.Destination, 0700); err != nil {
		return p.result, err
	}
	statePath := filepath.Join(cfg.State, "local-"+cfg.Output+".json")
	_ = readJSONFile(statePath, 1024*MiB, &p.state)
	if p.state.Files == nil {
		p.state.Files = map[string]localRecord{}
	}
	wanted := map[string]bool{}
	if cfg.Parallel < 1 {
		cfg.Parallel = 1
	}
	p.jobs = make(chan func() error)
	var workers sync.WaitGroup
	for i := 0; i < cfg.Parallel; i++ {
		workers.Add(1)
		go func() {
			defer workers.Done()
			for job := range p.jobs {
				if p.hooks.Cancel != nil && p.hooks.Cancel() {
					p.fail(errCancelled)
				}
				if p.err() != nil {
					continue
				}
				if err := job(); err != nil {
					p.fail(err)
				}
			}
		}()
	}
	finish := func() error {
		if p.jobs != nil {
			close(p.jobs)
			p.jobs = nil
			workers.Wait()
		}
		return p.err()
	}
	defer finish()
	for page := 0; ; {
		var answer struct {
			Entries []BrokerEntry `json:"entries"`
			Next    *int          `json:"next"`
		}
		if err := p.retry("catalog", func(*int64) error {
			return client.getJSON(fmt.Sprintf("%s/catalog?page=%d", p.prefix, page), &answer)
		}); err != nil {
			finish()
			return p.result, err
		}
		for _, e := range answer.Entries {
			if !p.selected(e) {
				continue
			}
			if !portablePath(e.Path) || !validHex(e.Key, 32) || !validHex(e.SHA256, 32) || e.Size < 0 {
				return p.result, errors.New("the broker sent an invalid catalog entry")
			}
			wanted[strings.ToLower(e.Path)] = true
			p.result.Files++
			if p.hooks.Cancel != nil && p.hooks.Cancel() {
				p.fail(errCancelled)
			}
			if err := p.err(); err != nil {
				finish()
				if errors.Is(err, errCancelled) {
					return p.result, err
				}
				return p.result, p.retired(err)
			}
			if err := p.file(e); err != nil {
				finish()
				return p.result, p.retired(fmt.Errorf("%s: %w", e.Path, err))
			}
		}
		if answer.Next == nil {
			break
		}
		page = *answer.Next
	}
	p.flushBundle()
	if err := finish(); err != nil {
		if errors.Is(err, errCancelled) {
			return p.result, err
		}
		return p.result, p.retired(err)
	}
	if cfg.RemoveExtra {
		if err := p.removeExtra(wanted); err != nil {
			return p.result, err
		}
	}
	if err := writeJSONFile(statePath, p.state); err != nil {
		return p.result, err
	}
	p.result.Seconds = int64(time.Since(started).Seconds())
	return p.result, nil
}

func (p *puller) selected(e BrokerEntry) bool {
	if len(p.cfg.Parts) == 0 {
		return true
	}
	for _, part := range p.cfg.Parts {
		if e.Part == part {
			return true
		}
	}
	return false
}

func (p *puller) local(e BrokerEntry) string {
	return filepath.Join(p.cfg.Destination, filepath.FromSlash(e.Path))
}

func (p *puller) progress(format string, args ...any) {
	if p.log != nil {
		fmt.Fprintf(p.log, format+"\n", args...)
	}
}

// retired explains a broken transfer when the broker retired the generation
// meanwhile (its source changed); otherwise the original error stands.
func (p *puller) retired(err error) error {
	var list struct {
		Generations []BrokerGeneration `json:"generations"`
	}
	if p.client.getJSON("/broker/v1/outputs/"+p.cfg.Output+"/generations", &list) != nil {
		return err
	}
	for _, g := range list.Generations {
		if g.ID == p.gen.ID && g.State != "ready" {
			return fmt.Errorf("generation is no longer available (%s); pull again after the next publication", g.StaleReason)
		}
	}
	return err
}

func (p *puller) err() error {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.failed
}

func (p *puller) fail(err error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.failed == nil {
		p.failed = err
	}
}

func (p *puller) add(f func(r *BrokerPulled)) {
	p.mu.Lock()
	defer p.mu.Unlock()
	f(&p.result)
}

// submit runs a transfer on a worker.
func (p *puller) submit(e BrokerEntry, job func() error) {
	p.jobs <- func() error {
		if err := job(); err != nil {
			return fmt.Errorf("%s: %w", e.Path, err)
		}
		return nil
	}
}

func (p *puller) file(e BrokerEntry) error {
	path := p.local(e)
	info, err := os.Lstat(path)
	switch {
	case os.IsNotExist(err):
		if seed := p.seedFor(e); seed != "" && !p.cfg.Full {
			p.submit(e, func() error {
				return p.retry(e.Path, func(moved *int64) error { return p.delta(e, seed, path, moved) })
			})
			return nil
		}
		return p.full(e, "no local copy to reuse")
	case err != nil:
		return err
	case !info.Mode().IsRegular():
		return errors.New("the local path exists and is not a regular file")
	}
	if info.Size() == e.Size {
		rec, cached := p.state.Files[e.Path]
		sum := ""
		if cached && rec.Size == info.Size() && rec.Written == info.ModTime().UnixNano() {
			sum = rec.SHA256
		} else if sum, err = hashLocal(path); err != nil {
			return err
		}
		if sum == e.SHA256 {
			p.add(func(r *BrokerPulled) { r.Same++; r.ReusedBytes += e.Size })
			if filetimeUnix(e.Modified) != info.ModTime().UnixNano() {
				_ = setWritten(path, e.Modified)
			}
			return p.remember(e, path)
		}
	}
	if p.cfg.Full || info.Size() == 0 || e.Size < brokerSmallFile {
		return p.full(e, "a whole download was asked for or the local copy is empty")
	}
	p.submit(e, func() error {
		return p.retry(e.Path, func(moved *int64) error { return p.delta(e, path, path, moved) })
	})
	return nil
}

func (p *puller) remember(e BrokerEntry, path string) error {
	info, err := os.Lstat(path)
	if err != nil {
		return err
	}
	p.mu.Lock()
	p.state.Files[e.Path] = localRecord{Size: info.Size(), Written: info.ModTime().UnixNano(), SHA256: e.SHA256}
	p.done++
	p.doneBytes += e.Size
	p.mu.Unlock()
	p.report()
	return nil
}

func (p *puller) report() {
	if p.hooks.Progress == nil {
		return
	}
	p.mu.Lock()
	done, total := p.done, p.total
	p.mu.Unlock()
	received := p.wire.Load()
	p.hooks.Progress(done, total, received, p.gen)
}

// full fetches a whole file: small ones ride in a bundle. why says, for a
// large file, why nothing local helps.
func (p *puller) full(e BrokerEntry, why string) error {
	if e.Size < brokerSmallFile {
		if p.bundleN+e.Size > brokerBundleBytes || len(p.bundle) >= brokerBundleFiles {
			p.flushBundle()
		}
		p.bundle = append(p.bundle, e)
		p.bundleN += e.Size
		p.expected.Add(e.Size)
		return nil
	}
	p.expected.Add(e.Size)
	p.announce(e, "%s: %s; downloading %s whole", e.Path, why, human(e.Size))
	p.submit(e, func() error { return p.content(e) })
	return nil
}

func partName(path string) string {
	return filepath.Join(filepath.Dir(path), "."+filepath.Base(path)+".hgs-pull")
}

// partFor names the published content a partial file was started for: its
// SHA-256 sits beside it. A partial file resumes only for that same content;
// one started for an earlier generation (or by a client that wrote no name)
// is begun again instead of being completed with another file's bytes.
func partFor(tmp string) string { return tmp + ".sha256" }

func partMatches(tmp, sha string) bool {
	b, err := os.ReadFile(partFor(tmp))
	return err == nil && strings.TrimSpace(string(b)) == sha
}

// dropPart removes a partial file and the name of its content.
func dropPart(tmp string) {
	os.Remove(tmp)
	os.Remove(partFor(tmp))
}

// install verifies a written temporary file and puts it in place.
func (p *puller) install(e BrokerEntry, tmp string, sum hash.Hash) error {
	if hex.EncodeToString(sum.Sum(nil)) != e.SHA256 {
		dropPart(tmp)
		return errors.New("received content does not match the published hash")
	}
	if err := setWritten(tmp, e.Modified); err != nil {
		return err
	}
	path := p.local(e)
	if err := os.Rename(tmp, path); err != nil {
		return err
	}
	os.Remove(partFor(tmp))
	return p.remember(e, path)
}

// errInterrupted is a whole-file transfer that stopped before its end: the
// partial file stays and the next attempt continues from it.
var errInterrupted = errors.New("transfer interrupted; pull again to resume")

// pullRetryFor bounds how long a pull keeps repeating a request through a
// dropped connection or a broker restart; pullPause grows the wait between
// attempts up to pullPauseMax.
var pullRetryFor, pullPause, pullPauseMax = 2 * time.Minute, 5 * time.Second, 15 * time.Second

// transient is a failure a repeated request can get past: the connection
// could not be made, broke or timed out, or a transfer stopped early. A
// refusal by the broker (other than busy), a wrong hash or an identity
// mismatch is not.
func transient(err error) bool {
	if errors.Is(err, errInterrupted) || errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
		return true
	}
	var op *net.OpError
	if errors.As(err, &op) {
		return true
	}
	var refused *brokerRefusal
	if errors.As(err, &refused) {
		return refused.status == http.StatusTooManyRequests || refused.status == http.StatusServiceUnavailable
	}
	var network net.Error
	return errors.As(err, &network) && network.Timeout()
}

// retry runs a request again after a transient failure, for up to
// pullRetryFor of failures in a row; each retry is logged. An attempt that
// received data before it failed starts a new run of failures, so a long
// transfer that breaks after hours is resumed like one that breaks at once.
// Another worker's failure ends it.
func (p *puller) retry(what string, request func(moved *int64) error) error {
	var failing time.Time
	attempt := 0
	for {
		var moved int64
		err := request(&moved)
		if err == nil || !transient(err) || p.err() != nil {
			return err
		}
		if failing.IsZero() || moved > 0 {
			failing, attempt = time.Now(), 0
		}
		attempt++
		pause := min(time.Duration(attempt)*pullPause, pullPauseMax)
		if time.Since(failing)+pause > pullRetryFor {
			return err
		}
		p.note(fmt.Sprintf("%s: %v; retrying in %s", what, err, pause))
		time.Sleep(pause)
	}
}

// content receives a whole file, resuming it after an interruption or a
// network failure; a refusal by the broker or a wrong hash ends at once.
func (p *puller) content(e BrokerEntry) error {
	return p.retry(e.Path, func(moved *int64) error { return p.contentOnce(e, moved) })
}

func (p *puller) contentOnce(e BrokerEntry, moved *int64) error {
	path := p.local(e)
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		return err
	}
	tmp := partName(path)
	sum := sha256.New()
	offset := int64(0)
	if info, err := os.Lstat(tmp); err == nil && info.Mode().IsRegular() && info.Size() <= e.Size && partMatches(tmp, e.SHA256) {
		// Resume: the bytes already here count toward the hash.
		f, err := os.Open(tmp)
		if err == nil {
			offset, err = io.Copy(sum, f)
			f.Close()
		}
		if err != nil {
			offset, sum = 0, sha256.New()
		}
	}
	header := map[string]string{}
	if offset > 0 {
		header["Range"] = fmt.Sprintf("bytes=%d-", offset)
	}
	resp, err := p.client.do(http.MethodGet, p.prefix+"/files/"+e.Key+"/content", nil, header)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	flags := os.O_CREATE | os.O_WRONLY | os.O_TRUNC
	if offset > 0 && resp.StatusCode == http.StatusPartialContent {
		flags = os.O_WRONLY | os.O_APPEND
	} else {
		offset, sum = 0, sha256.New()
		if err := os.WriteFile(partFor(tmp), []byte(e.SHA256), 0600); err != nil {
			return err
		}
	}
	out, err := os.OpenFile(tmp, flags, 0600)
	if err != nil {
		return err
	}
	n, err := io.Copy(io.MultiWriter(out, sum), io.LimitReader(p.meter(resp.Body, moved), e.Size-offset))
	syncErr := out.Sync()
	closeErr := out.Close()
	if err != nil || syncErr != nil || closeErr != nil || offset+n != e.Size {
		return interrupted(err)
	}
	p.add(func(r *BrokerPulled) { r.ReceivedBytes += n; r.Full++ })
	return p.install(e, tmp, sum)
}

// flushBundle hands the collected small files to a worker as one request.
func (p *puller) flushBundle() {
	if len(p.bundle) == 0 {
		return
	}
	items := p.bundle
	p.bundle, p.bundleN = nil, 0
	p.jobs <- func() error {
		// A retry asks only for the files the broken bundle did not install.
		return p.retry("bundle", func(moved *int64) error {
			if err := p.fetchBundle(&items, moved); err != nil {
				return fmt.Errorf("%d files left: %w", len(items), err)
			}
			return nil
		})
	}
}

// fetchBundle receives the files of one bundle request, removing each from
// items once it is installed.
func (p *puller) fetchBundle(pending *[]BrokerEntry, moved *int64) error {
	items := *pending
	keys := make([]string, len(items))
	for i, e := range items {
		keys[i] = e.Key
	}
	body, _ := json.Marshal(map[string]any{"keys": keys})
	resp, err := p.client.do(http.MethodPost, p.prefix+"/bundle", bytes.NewReader(body), map[string]string{"Content-Type": "application/json"})
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	in := bufio.NewReaderSize(p.meter(resp.Body, moved), 1<<20)
	for _, e := range items {
		var head [40]byte
		if _, err := io.ReadFull(in, head[:]); err != nil {
			return interrupted(err)
		}
		if hex.EncodeToString(head[:32]) != e.Key || int64(binary.BigEndian.Uint64(head[32:])) != e.Size {
			return errors.New("bundle order mismatch")
		}
		path := p.local(e)
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			return err
		}
		tmp := partName(path)
		os.Remove(partFor(tmp))
		out, err := os.OpenFile(tmp, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0600)
		if err != nil {
			return err
		}
		sum := sha256.New()
		n, err := io.Copy(io.MultiWriter(out, sum), io.LimitReader(in, e.Size))
		syncErr, closeErr := out.Sync(), out.Close()
		if err != nil || syncErr != nil || closeErr != nil || n != e.Size {
			return interrupted(err)
		}
		p.add(func(r *BrokerPulled) { r.ReceivedBytes += n; r.Full++ })
		if err := p.install(e, tmp, sum); err != nil {
			return fmt.Errorf("%s: %w", e.Path, err)
		}
		*pending = (*pending)[1:]
	}
	return nil
}

// spoolStore serves the chunks a delta response carried, and fetches any
// other chunk the assembly asks for (stash fallback) from the broker.
type spoolStore struct {
	file   *os.File
	at     map[d.ChunkID][2]int64
	client *brokerClient
	prefix string
	key    string
}

func (s *spoolStore) GetChunk(id d.ChunkID) (*d.Chunk, error) {
	if loc, ok := s.at[id]; ok {
		b := make([]byte, loc[1])
		if _, err := s.file.ReadAt(b, loc[0]); err != nil {
			return nil, err
		}
		return d.NewChunkWithID(id, b, false)
	}
	resp, err := s.client.do(http.MethodGet, s.prefix+"/files/"+s.key+"/chunks/"+hex.EncodeToString(id[:]), nil, nil)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	b, err := io.ReadAll(io.LimitReader(resp.Body, 16*MiB+1))
	if err != nil {
		return nil, err
	}
	return d.NewChunkWithID(id, b, false)
}

func (s *spoolStore) HasChunk(id d.ChunkID) (bool, error) { return true, nil }
func (s *spoolStore) Close() error                        { return nil }
func (s *spoolStore) String() string                      { return "broker-delta" }

// delta sends the chunk list of a local file, the seed; the broker answers
// with the missing chunks or with the whole file. The seed is the previous
// version at the same path (rebuilt in place) or a similar file found in a
// seed_from folder (left untouched; the new file is built beside it).
func (p *puller) delta(e BrokerEntry, seedPath, path string, moved *int64) error {
	inPlace := seedPath == path
	avg := p.gen.Average
	local, _, err := d.IndexFromFile(context.Background(), seedPath, 1, avg/4, avg, avg*4, d.NullProgressBar{})
	if err != nil {
		return err
	}
	ids := make([]byte, 0, len(local.Chunks)*32)
	seen := map[d.ChunkID]bool{}
	var localSize int64
	for _, c := range local.Chunks {
		localSize += int64(c.Size)
		if !seen[c.ID] {
			seen[c.ID] = true
			ids = append(ids, c.ID[:]...)
		}
	}
	resp, err := p.client.do(http.MethodPost, p.prefix+"/files/"+e.Key+"/delta", bytes.NewReader(ids), map[string]string{"Content-Type": "application/octet-stream"})
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	in := bufio.NewReaderSize(p.meter(resp.Body, moved), 1<<20)
	line, err := in.ReadSlice('\n')
	if err != nil && err != bufio.ErrBufferFull {
		return interrupted(err)
	}
	if err != nil || len(line) > 4096 {
		return errors.New("invalid delta answer")
	}
	var head struct {
		Mode       string `json:"mode"`
		Bytes      int64  `json:"bytes"`
		IndexBytes int64  `json:"index_bytes"`
		Chunks     int    `json:"chunks"`
	}
	if err := json.Unmarshal(line, &head); err != nil {
		return errors.New("invalid delta answer")
	}
	from := "the local copy"
	if !inPlace {
		from = "seed " + seedPath
	}
	if head.Mode == "full" {
		p.expected.Add(e.Size)
		p.announce(e, "%s: too little of %s matches; downloading %s whole", e.Path, from, human(e.Size))
		tmp := partName(path)
		os.Remove(partFor(tmp))
		out, err := os.OpenFile(tmp, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0600)
		if err != nil {
			return err
		}
		sum := sha256.New()
		n, err := io.Copy(io.MultiWriter(out, sum), io.LimitReader(in, e.Size))
		syncErr, closeErr := out.Sync(), out.Close()
		if err != nil || syncErr != nil || closeErr != nil || n != e.Size {
			return interrupted(err)
		}
		p.add(func(r *BrokerPulled) { r.ReceivedBytes += n; r.Full++ })
		return p.install(e, tmp, sum)
	}
	if head.Mode != "delta" || head.IndexBytes <= 0 || head.IndexBytes > maxWireIndex || head.Chunks < 0 || head.Chunks > maxWireChunks {
		return errors.New("invalid delta answer")
	}
	indexBytes := make([]byte, head.IndexBytes)
	if _, err := io.ReadFull(in, indexBytes); err != nil {
		return interrupted(err)
	}
	target, err := d.IndexFromReader(bytes.NewReader(indexBytes))
	if err != nil || target.Length() != e.Size || len(target.Chunks) != e.Chunks {
		return errors.New("the broker sent an index that does not match the catalog")
	}
	p.expected.Add(head.Bytes + head.IndexBytes)
	p.announce(e, "%s: reusing %s from %s, fetching %s", e.Path, human(e.Size-head.Bytes), from, human(head.Bytes))
	spoolPath := filepath.Join(p.cfg.State, "delta-"+e.Key[:16]+".spool")
	spool, err := os.OpenFile(spoolPath, os.O_CREATE|os.O_RDWR|os.O_TRUNC, 0600)
	if err != nil {
		return err
	}
	defer func() { spool.Close(); os.Remove(spoolPath) }()
	store := &spoolStore{file: spool, at: map[d.ChunkID][2]int64{}, client: p.client, prefix: p.prefix, key: e.Key}
	var at int64
	maxChunk := int64(avg * 4)
	buf := make([]byte, maxChunk)
	for i := 0; i < head.Chunks; i++ {
		var frame [36]byte
		if _, err := io.ReadFull(in, frame[:]); err != nil {
			return interrupted(err)
		}
		size := int64(binary.BigEndian.Uint32(frame[32:]))
		if size <= 0 || size > maxChunk {
			return errors.New("invalid delta chunk")
		}
		b := buf[:size]
		if _, err := io.ReadFull(in, b); err != nil {
			return interrupted(err)
		}
		var id d.ChunkID
		copy(id[:], frame[:32])
		if sha256.Sum256(b) != id {
			return errors.New("a delta chunk does not match its hash")
		}
		if _, err := spool.WriteAt(b, at); err != nil {
			return err
		}
		store.at[id] = [2]int64{at, size}
		at += size
	}
	p.add(func(r *BrokerPulled) { r.ReceivedBytes += at })
	// In place the file is its own seed; from another file the result is
	// built in the partial name and renamed once it verifies.
	out := path
	if !inPlace {
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			return err
		}
		out = partName(path)
		dropPart(out)
	}
	seed, err := d.NewFileSeed(out, seedPath, local)
	if err != nil {
		return err
	}
	stash := p.cfg.StashBytes
	if _, err := d.AssembleFile(context.Background(), out, target, store, []d.Seed{seed}, d.AssembleOptions{N: 1, StashLimitBytes: &stash}); err != nil {
		p.progress("delta assembly of %s failed (%v); fetching it whole", e.Path, err)
		if !inPlace {
			dropPart(out)
		}
		return p.content(e)
	}
	sum, err := hashLocal(out)
	if err != nil {
		return err
	}
	if sum != e.SHA256 {
		p.progress("delta result of %s did not verify; fetching it whole", e.Path)
		if !inPlace {
			dropPart(out)
		}
		return p.content(e)
	}
	if err := setWritten(out, e.Modified); err != nil {
		return err
	}
	if !inPlace {
		if err := os.Rename(out, path); err != nil {
			return err
		}
	}
	p.add(func(r *BrokerPulled) { r.Delta++; r.ReusedBytes += e.Size - at })
	return p.remember(e, path)
}

// removeExtra deletes local files the generation does not contain.
func (p *puller) removeExtra(wanted map[string]bool) error {
	return filepath.WalkDir(p.cfg.Destination, func(path string, e fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if e.IsDir() || !e.Type().IsRegular() {
			return nil
		}
		rel, err := filepath.Rel(p.cfg.Destination, path)
		if err != nil {
			return err
		}
		rel = filepath.ToSlash(rel)
		if wanted[strings.ToLower(rel)] {
			return nil
		}
		if err := os.Remove(path); err != nil {
			return err
		}
		delete(p.state.Files, rel)
		p.result.Removed++
		return nil
	})
}
