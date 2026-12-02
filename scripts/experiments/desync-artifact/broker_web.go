// The brokers' web face for people. It runs on the client's own loopback,
// reads every configured broker through the client's pinned connection, and
// lets a person fetch an output into a folder, browse a generation and
// download single files. It knows nothing of any project: kinds, outputs,
// parts and sources come from each broker's configuration.
package main

import (
	"context"
	"crypto/subtle"
	_ "embed"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"os/signal"
	"path"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

//go:embed broker_web.html
var webPage string

//go:embed broker_web.js
var webScript string

//go:embed broker_web.css
var webStyle string

// BrokerRef is one broker a client knows.
type BrokerRef struct {
	Name     string `json:"name"`
	Endpoint string `json:"endpoint"`
	Broker   string `json:"broker_fingerprint"`
}

// BrokerClientConfig is a client's list of brokers with one identity, as the
// web face and Zerus keep it.
type BrokerClientConfig struct {
	Identity string      `json:"identity"`
	State    string      `json:"state"`
	Parallel int         `json:"parallel,omitempty"`
	Brokers  []BrokerRef `json:"brokers"`
}

// loadClientConfig reads a client configuration, or turns a single pull
// configuration into one with one broker.
func loadClientConfig(path string) (*BrokerClientConfig, error) {
	var probe map[string]json.RawMessage
	if err := readJSONFile(path, MiB, &probe); err != nil {
		return nil, fmt.Errorf("configuration: %w", err)
	}
	if _, ok := probe["brokers"]; ok {
		var cfg BrokerClientConfig
		if err := readStrictJSON(path, MiB, &cfg); err != nil {
			return nil, err
		}
		if cfg.State == "" {
			cfg.State = filepath.Join(filepath.Dir(path), "state")
		}
		return &cfg, nil
	}
	pull, err := loadPullConfig(path)
	if err != nil {
		return nil, err
	}
	return &BrokerClientConfig{Identity: pull.Identity, State: pull.State, Parallel: pull.Parallel,
		Brokers: []BrokerRef{{Name: "broker", Endpoint: pull.Endpoint, Broker: pull.Broker}}}, nil
}

type webPull struct {
	ID          string        `json:"id"`
	Broker      string        `json:"broker"`
	Output      string        `json:"output"`
	Branch      string        `json:"branch"`
	Generation  string        `json:"generation"`
	Parts       []string      `json:"parts,omitempty"`
	Destination string        `json:"destination"`
	State       string        `json:"state"` // running, done, failed, cancelled
	Done        int           `json:"done"`
	Total       int           `json:"total"`
	Received    int64         `json:"received"`
	Note        string        `json:"note,omitempty"` // the latest line about a transfer
	Started     string        `json:"started"`
	Finished    string        `json:"finished,omitempty"`
	Error       string        `json:"error,omitempty"`
	Result      *BrokerPulled `json:"result,omitempty"`
	cancel      atomic.Bool
}

type webPrefs struct {
	Destinations map[string]string `json:"destinations"`
}

type webServer struct {
	path    string // the client configuration file
	launch  string // the secret of the address the page was opened with
	token   string
	origin  string
	mu      sync.Mutex
	cfg     *BrokerClientConfig
	clients map[string]*brokerClient
	pulls   []*webPull
	catalog map[string][]BrokerEntry
	order   []string
	stamp   string // the broker list file as last read or written
}

func (s *webServer) prefsPath() string { return filepath.Join(filepath.Dir(s.path), "web-prefs.json") }

func (s *webServer) readPrefs() webPrefs {
	var p webPrefs
	_ = readJSONFile(s.prefsPath(), MiB, &p)
	if p.Destinations == nil {
		p.Destinations = map[string]string{}
	}
	return p
}

func (s *webServer) ref(name string) (BrokerRef, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, b := range s.cfg.Brokers {
		if b.Name == name {
			return b, true
		}
	}
	return BrokerRef{}, false
}

// client returns the pinned connection of a broker, made once.
func (s *webServer) client(name string) (*brokerClient, BrokerRef, error) {
	b, ok := s.ref(name)
	if !ok {
		return nil, b, errors.New("unknown broker")
	}
	key := b.Name + "|" + b.Endpoint + "|" + b.Broker
	s.mu.Lock()
	c := s.clients[key]
	s.mu.Unlock()
	if c != nil {
		return c, b, nil
	}
	c, err := newBrokerClient(&BrokerPullConfig{Identity: s.cfg.Identity, Endpoint: b.Endpoint, Broker: b.Broker, Parallel: 4})
	if err != nil {
		return nil, b, err
	}
	s.mu.Lock()
	s.clients[key] = c
	s.mu.Unlock()
	return c, b, nil
}

const launchCookie = "broker_launch"

// frameAncestors lets only the Zerus window (and the page itself) frame it.
const frameAncestors = "frame-ancestors 'self' http://tauri.localhost https://tauri.localhost tauri://localhost"

// embedAncestors adds the desktop app's dev server for the embedded page,
// which needs the launch secret in its address anyway.
const embedAncestors = frameAncestors + " http://127.0.0.1:1420"

// allowed: only whoever opened the launch address (it carries a secret that
// becomes an HttpOnly cookie), so another account or program on this
// computer cannot use this client's key. Actions also need the page's token
// and a same-origin request, so no web site can start a pull.
func (s *webServer) allowed(r *http.Request, action bool) bool {
	if h, _, _ := net.SplitHostPort(r.Host); !net.ParseIP(h).IsLoopback() {
		return false
	}
	// The launch secret arrives as the cookie of the browser page, or, for the
	// page Zerus embeds, as a header (a download link carries it as a parameter).
	secret := r.Header.Get("X-Broker-Launch")
	if secret == "" {
		secret = r.URL.Query().Get("launch")
	}
	if secret == "" {
		if c, err := r.Cookie(launchCookie); err == nil {
			secret = c.Value
		}
	}
	if subtle.ConstantTimeCompare([]byte(secret), []byte(s.launch)) != 1 {
		return false
	}
	if !action {
		return true
	}
	if o := r.Header.Get("Origin"); o != s.origin && (o != "" || r.Method == http.MethodPost) {
		return false
	}
	token := r.Header.Get("X-Broker-Token")
	if token == "" {
		token = r.URL.Query().Get("token")
	}
	return subtle.ConstantTimeCompare([]byte(token), []byte(s.token)) == 1
}

func webJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}

func webError(w http.ResponseWriter, status int, message string) {
	webJSON(w, status, map[string]string{"error": message})
}

func (s *webServer) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	// The launch address: trade its secret for a cookie, then drop it from the address bar.
	if r.Method == http.MethodGet && r.URL.Path == "/open" {
		if h, _, _ := net.SplitHostPort(r.Host); net.ParseIP(h).IsLoopback() &&
			subtle.ConstantTimeCompare([]byte(r.URL.Query().Get("k")), []byte(s.launch)) == 1 {
			http.SetCookie(w, &http.Cookie{Name: launchCookie, Value: s.launch, Path: "/", HttpOnly: true, SameSite: http.SameSiteStrictMode})
			target := "/"
			if f := r.URL.Query().Get("at"); f != "" {
				target = "/#" + url.PathEscape(f)
			}
			http.Redirect(w, r, target, http.StatusSeeOther)
			return
		}
		http.Error(w, "this address has expired; start the page again", http.StatusForbidden)
		return
	}
	// Zerus embeds the page: /embed?k=SECRET serves it with the secret, which
	// its requests then send as a header; only the Zerus window may frame it.
	w.Header().Set("Cross-Origin-Embedder-Policy", "require-corp")
	if r.Method == http.MethodGet && r.URL.Path == "/embed" {
		w.Header().Set("Cross-Origin-Resource-Policy", "cross-origin")
		if h, _, _ := net.SplitHostPort(r.Host); net.ParseIP(h).IsLoopback() &&
			subtle.ConstantTimeCompare([]byte(r.URL.Query().Get("k")), []byte(s.launch)) == 1 {
			w.Header().Set("Content-Security-Policy", "default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; "+embedAncestors)
			w.Header().Set("Content-Type", "text/html; charset=utf-8")
			w.Header().Set("Cache-Control", "no-store")
			page := strings.Replace(webPage, "{{TOKEN}}", s.token, 1)
			page = strings.Replace(page, `<meta name="broker-launch" content="">`, `<meta name="broker-launch" content="`+s.launch+`">`, 1)
			io.WriteString(w, page)
			return
		}
		http.Error(w, "this address has expired; open the page from Zerus again", http.StatusForbidden)
		return
	}
	if r.Method == http.MethodGet && (r.URL.Path == "/app.js" || r.URL.Path == "/app.css") {
		if h, _, _ := net.SplitHostPort(r.Host); !net.ParseIP(h).IsLoopback() {
			http.Error(w, "loopback only", http.StatusForbidden)
			return
		}
		if r.URL.Path == "/app.js" {
			w.Header().Set("Content-Type", "text/javascript; charset=utf-8")
			io.WriteString(w, webScript)
		} else {
			w.Header().Set("Content-Type", "text/css; charset=utf-8")
			io.WriteString(w, webStyle)
		}
		return
	}
	action := r.Method == http.MethodPost || r.URL.Path == "/api/file"
	if !s.allowed(r, action) {
		http.Error(w, "Open this page from the address hgs-executor broker-web printed, or from Zerus.", http.StatusForbidden)
		return
	}
	w.Header().Set("Content-Security-Policy", "default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; "+frameAncestors)
	switch {
	case r.Method == http.MethodGet && r.URL.Path == "/":
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Cache-Control", "no-store")
		io.WriteString(w, strings.Replace(webPage, "{{TOKEN}}", s.token, 1))
	case r.Method == http.MethodGet && r.URL.Path == "/api/status":
		s.status(w)
	case r.Method == http.MethodGet && r.URL.Path == "/api/browse":
		s.browse(w, r)
	case r.Method == http.MethodGet && r.URL.Path == "/api/file":
		s.file(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/pull":
		s.startPull(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/cancel":
		s.cancelPull(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/open":
		s.openFolder(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/pick":
		s.pickFolder(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/device":
		s.deviceRemote(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/request":
		s.requestRemote(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/access":
		s.accessRemote(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/delete":
		s.deleteRemote(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/brokers/add":
		s.addBroker(w, r)
	case r.Method == http.MethodPost && r.URL.Path == "/api/brokers/remove":
		s.removeBroker(w, r)
	default:
		http.NotFound(w, r)
	}
}

// ---- status of every broker ----

type webBroker struct {
	Name        string          `json:"name"`
	Endpoint    string          `json:"endpoint"`
	Fingerprint string          `json:"fingerprint"`
	Online      bool            `json:"online"`
	Error       string          `json:"error,omitempty"`
	Groups      []kindGroup     `json:"groups"`
	Jobs        []BrokerJob     `json:"jobs"`
	Devices     []DeviceState   `json:"devices"`
	DevGroups   []string        `json:"device_groups"`
	Store       storeSummary    `json:"store"`
	Requests    []AccessRequest `json:"access_requests"`
}

type storeSummary struct {
	Bytes   int64   `json:"bytes"`
	LimitGB float64 `json:"limit_gb"`
}

func (s *webServer) status(w http.ResponseWriter) {
	s.mu.Lock()
	s.syncBrokers()
	refs := append([]BrokerRef(nil), s.cfg.Brokers...)
	s.mu.Unlock()
	brokers := make([]webBroker, len(refs))
	var wg sync.WaitGroup
	for i, b := range refs {
		wg.Add(1)
		go func(i int, b BrokerRef) {
			defer wg.Done()
			out := webBroker{Name: b.Name, Endpoint: b.Endpoint, Fingerprint: b.Broker, Groups: []kindGroup{}, Jobs: []BrokerJob{}, Devices: []DeviceState{}, Requests: []AccessRequest{}}
			client, _, err := s.client(b.Name)
			var st viewStatus
			if err == nil {
				done := make(chan struct{})
				go func() { st, err = fetchStatus(client); close(done) }()
				select {
				case <-done:
				case <-time.After(10 * time.Second):
					err = errors.New("no answer within 10 seconds")
				}
			}
			if err != nil {
				out.Error = err.Error()
			} else {
				out.Online = true
				out.Groups = groups(st)
				out.Jobs = st.Jobs
				if st.Devices != nil {
					out.Devices = st.Devices
				}
				out.DevGroups = st.Groups
				out.Store = storeSummary{st.StoreBytes, st.StoreLimit}
				if st.Requests != nil {
					out.Requests = st.Requests
				}
			}
			brokers[i] = out
		}(i, b)
	}
	wg.Wait()
	fingerprint := ""
	if _, fp, err := loadIdentity(s.cfg.Identity); err == nil {
		fingerprint = fp
	}
	s.mu.Lock()
	pulls := make([]*webPull, len(s.pulls))
	copy(pulls, s.pulls)
	s.mu.Unlock()
	webJSON(w, 200, map[string]any{"now": time.Now().Format("15:04:05"), "brokers": brokers, "pulls": pulls,
		"prefs": s.readPrefs(), "client": map[string]string{"fingerprint": fingerprint}})
}

// ---- adding and removing brokers ----

func (s *webServer) saveConfig() error {
	err := writeJSONFile(s.path, s.cfg)
	s.stamp = fileStamp(s.path)
	return err
}

func fileStamp(path string) string {
	if info, err := os.Stat(path); err == nil {
		return fmt.Sprintf("%d:%d", info.Size(), info.ModTime().UnixNano())
	}
	return ""
}

// syncBrokers takes the broker list another page of this account saved
// (Zerus's and a browser's page share the file). The caller holds s.mu.
func (s *webServer) syncBrokers() {
	stamp := fileStamp(s.path)
	if stamp == "" || stamp == s.stamp {
		return
	}
	if fresh, err := loadClientConfig(s.path); err == nil {
		s.cfg.Brokers = fresh.Brokers
		s.stamp = stamp
	}
}

func (s *webServer) addBroker(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Name       string `json:"name"`
		Connection string `json:"connection"`
	}
	if json.NewDecoder(io.LimitReader(r.Body, 64*1024)).Decode(&req) != nil {
		webError(w, 400, "invalid request")
		return
	}
	// The connection is what "broker-connection" prints on the broker.
	var conn struct {
		Endpoints   []string `json:"endpoints"`
		Endpoint    string   `json:"endpoint"`
		Fingerprint string   `json:"broker_fingerprint"`
	}
	if json.Unmarshal([]byte(req.Connection), &conn) != nil {
		webError(w, 400, "paste the connection the broker's operator gave you (the output of hgs-executor broker-connection)")
		return
	}
	endpoint := conn.Endpoint
	if endpoint == "" && len(conn.Endpoints) > 0 {
		endpoint = conn.Endpoints[0]
	}
	name := strings.TrimSpace(req.Name)
	if !brokerName.MatchString(name) {
		webError(w, 400, "a name is 1..64 letters, digits, dot, dash or underscore")
		return
	}
	if !validHex(strings.ToLower(conn.Fingerprint), 32) {
		webError(w, 400, "the connection has no broker fingerprint")
		return
	}
	if _, err := newBrokerClient(&BrokerPullConfig{Identity: s.cfg.Identity, Endpoint: endpoint, Broker: strings.ToLower(conn.Fingerprint)}); err != nil {
		webError(w, 400, err.Error())
		return
	}
	s.mu.Lock()
	s.syncBrokers()
	kept := s.cfg.Brokers[:0]
	for _, b := range s.cfg.Brokers {
		if b.Name != name {
			kept = append(kept, b)
		}
	}
	s.cfg.Brokers = append(kept, BrokerRef{Name: name, Endpoint: endpoint, Broker: strings.ToLower(conn.Fingerprint)})
	err := s.saveConfig()
	s.mu.Unlock()
	if err != nil {
		webError(w, 500, err.Error())
		return
	}
	webJSON(w, 200, map[string]string{"added": name})
}

func (s *webServer) removeBroker(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Name string `json:"name"`
	}
	if json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&req) != nil {
		webError(w, 400, "invalid request")
		return
	}
	s.mu.Lock()
	s.syncBrokers()
	kept := s.cfg.Brokers[:0]
	for _, b := range s.cfg.Brokers {
		if b.Name != req.Name {
			kept = append(kept, b)
		}
	}
	s.cfg.Brokers = kept
	err := s.saveConfig()
	s.mu.Unlock()
	if err != nil {
		webError(w, 500, err.Error())
		return
	}
	webJSON(w, 200, map[string]string{"removed": req.Name})
}

// deleteRemote asks a broker to delete a generation or a branch's builds;
// the broker checks the right itself.
func (s *webServer) deleteRemote(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Broker     string `json:"broker"`
		Output     string `json:"output"`
		Generation string `json:"generation,omitempty"`
		Branch     string `json:"branch,omitempty"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil || !brokerName.MatchString(req.Output) || (req.Generation == "") == (req.Branch == "") {
		webError(w, 400, "invalid request")
		return
	}
	client, _, err := s.client(req.Broker)
	if err != nil {
		webError(w, 400, err.Error())
		return
	}
	body, _ := json.Marshal(map[string]string{"generation": req.Generation, "branch": req.Branch})
	if req.Generation == "" {
		body, _ = json.Marshal(map[string]string{"branch": req.Branch})
	} else {
		body, _ = json.Marshal(map[string]string{"generation": req.Generation})
	}
	resp, err := client.do(http.MethodPost, "/broker/v1/outputs/"+req.Output+"/delete", strings.NewReader(string(body)), map[string]string{"Content-Type": "application/json"})
	if err != nil {
		webError(w, 502, err.Error())
		return
	}
	defer resp.Body.Close()
	var answer map[string]any
	_ = json.NewDecoder(io.LimitReader(resp.Body, 64*1024)).Decode(&answer)
	s.mu.Lock()
	for k := range s.catalog {
		if strings.HasPrefix(k, req.Broker+"/"+req.Output+"/") {
			delete(s.catalog, k)
		}
	}
	s.mu.Unlock()
	webJSON(w, 200, answer)
}

// deviceRemote reserves, releases or marks a broker's device; the broker
// checks the right itself.
func (s *webServer) deviceRemote(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Broker  string `json:"broker"`
		Device  string `json:"device"`
		Action  string `json:"action"`
		Purpose string `json:"purpose"`
		Minutes int    `json:"minutes"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil || !brokerName.MatchString(req.Device) {
		webError(w, 400, "invalid request")
		return
	}
	client, _, err := s.client(req.Broker)
	if err != nil {
		webError(w, 400, err.Error())
		return
	}
	body, _ := json.Marshal(map[string]any{"action": req.Action, "purpose": req.Purpose, "minutes": req.Minutes})
	resp, err := client.do(http.MethodPost, "/broker/v1/devices/"+req.Device, strings.NewReader(string(body)), map[string]string{"Content-Type": "application/json"})
	if err != nil {
		webError(w, 409, err.Error())
		return
	}
	defer resp.Body.Close()
	var answer map[string]any
	_ = json.NewDecoder(io.LimitReader(resp.Body, 64*1024)).Decode(&answer)
	webJSON(w, 200, answer)
}

// ---- fetching ----

type pullRequest struct {
	Broker      string   `json:"broker"`
	Output      string   `json:"output"`
	Branch      string   `json:"branch"`
	Generation  string   `json:"generation"`
	Parts       []string `json:"parts"`
	Destination string   `json:"destination"`
	RemoveExtra bool     `json:"remove_extra"`
	Full        bool     `json:"full"`
}

func (s *webServer) startPull(w http.ResponseWriter, r *http.Request) {
	var req pullRequest
	decoder := json.NewDecoder(io.LimitReader(r.Body, 64*1024))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&req); err != nil {
		webError(w, 400, "invalid request")
		return
	}
	dest := strings.TrimSpace(req.Destination)
	b, ok := s.ref(req.Broker)
	if !ok || !brokerName.MatchString(req.Output) || (req.Generation != "" && !validGenerationID(req.Generation)) {
		webError(w, 400, "invalid broker, output or generation")
		return
	}
	if err := localPath(dest); err != nil {
		webError(w, 400, `the folder must be a full path on a local drive, like D:\Builds\Game`)
		return
	}
	if req.RemoveExtra && len(req.Parts) > 0 {
		webError(w, 400, "removing other files applies to a whole output, not to parts")
		return
	}
	s.mu.Lock()
	for _, p := range s.pulls {
		if p.State == "running" && strings.EqualFold(filepath.Clean(p.Destination), filepath.Clean(dest)) {
			s.mu.Unlock()
			webError(w, 409, "a fetch into this folder is already running")
			return
		}
	}
	id, _ := newIdentity()
	pull := &webPull{ID: id[:12], Broker: b.Name, Output: req.Output, Branch: req.Branch, Generation: req.Generation, Parts: req.Parts,
		Destination: dest, State: "running", Started: time.Now().Format("15:04:05")}
	s.pulls = append([]*webPull{pull}, s.pulls...)
	if len(s.pulls) > 30 {
		s.pulls = s.pulls[:30]
	}
	s.mu.Unlock()
	prefs := s.readPrefs()
	prefs.Destinations[b.Name+"/"+req.Output] = dest
	_ = writeJSONFile(s.prefsPath(), prefs)
	cfg := &BrokerPullConfig{Identity: s.cfg.Identity, Endpoint: b.Endpoint, Broker: b.Broker, Output: req.Output,
		Branch: req.Branch, Generation: req.Generation, Parts: req.Parts, Destination: dest, RemoveExtra: req.RemoveExtra,
		Full: req.Full, Parallel: s.cfg.Parallel, StashBytes: 256 * MiB}
	if cfg.Parallel == 0 {
		cfg.Parallel = 4
	}
	// The state stays beside the client's configuration, outside every
	// destination, one per destination.
	cfg.State = filepath.Join(s.cfg.State, "pulls", sumBytes([]byte(strings.ToLower(filepath.Clean(dest))))[:16])
	go func() {
		result, err := pullOutputWith(cfg, nil, PullHooks{
			Progress: func(done, total int, received int64, g BrokerGeneration) {
				s.mu.Lock()
				pull.Done, pull.Total, pull.Received, pull.Generation, pull.Branch = done, total, received, g.ID, branchOf(g)
				s.mu.Unlock()
			},
			Cancel: pull.cancel.Load,
			Note: func(line string) {
				s.mu.Lock()
				pull.Note = line
				s.mu.Unlock()
			},
		})
		s.mu.Lock()
		defer s.mu.Unlock()
		pull.Finished = time.Now().Format("15:04:05")
		switch {
		case errors.Is(err, errCancelled):
			pull.State = "cancelled"
		case err != nil:
			pull.State, pull.Error = "failed", err.Error()
		default:
			pull.State, pull.Result = "done", &result
			pull.Done = pull.Total
		}
	}()
	webJSON(w, 200, pull)
}

func (s *webServer) findPull(r *http.Request) *webPull {
	var req struct {
		ID string `json:"id"`
	}
	if json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&req) != nil {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, p := range s.pulls {
		if p.ID == req.ID {
			return p
		}
	}
	return nil
}

func (s *webServer) cancelPull(w http.ResponseWriter, r *http.Request) {
	p := s.findPull(r)
	if p == nil {
		webError(w, 404, "unknown fetch")
		return
	}
	p.cancel.Store(true)
	webJSON(w, 200, map[string]string{"state": "cancelling"})
}

func (s *webServer) openFolder(w http.ResponseWriter, r *http.Request) {
	p := s.findPull(r)
	if p == nil {
		webError(w, 404, "unknown fetch")
		return
	}
	if info, err := os.Stat(p.Destination); err != nil || !info.IsDir() {
		webError(w, 404, "the folder does not exist")
		return
	}
	_ = exec.Command("explorer.exe", p.Destination).Start()
	webJSON(w, 200, map[string]string{"opened": p.Destination})
}

// pickFolder shows this computer's own folder dialog.
func (s *webServer) pickFolder(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Start string `json:"start"`
	}
	_ = json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&req)
	script := `Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; ` +
		`$d.Description = 'Folder to fetch into'; $d.ShowNewFolderButton = $true; ` +
		`if ($env:BROKER_START -and (Test-Path -LiteralPath $env:BROKER_START)) { $d.SelectedPath = $env:BROKER_START }; ` +
		`$f = New-Object System.Windows.Forms.Form; $f.TopMost = $true; ` +
		`if ($d.ShowDialog($f) -eq 'OK') { [Console]::Out.Write($d.SelectedPath) }`
	cmd := exec.Command("powershell.exe", "-NoProfile", "-STA", "-Command", script)
	cmd.Env = append(os.Environ(), "BROKER_START="+req.Start)
	out, err := cmd.Output()
	if err != nil {
		webError(w, 500, "the folder dialog did not open")
		return
	}
	webJSON(w, 200, map[string]string{"path": strings.TrimSpace(string(out))})
}

// ---- browsing and single files ----

func (s *webServer) entries(broker, output, generation string) ([]BrokerEntry, error) {
	client, _, err := s.client(broker)
	if err != nil {
		return nil, err
	}
	key := broker + "/" + output + "/" + generation
	s.mu.Lock()
	if list, ok := s.catalog[key]; ok {
		s.mu.Unlock()
		return list, nil
	}
	s.mu.Unlock()
	var all []BrokerEntry
	for page := 0; ; {
		var answer struct {
			Entries []BrokerEntry `json:"entries"`
			Next    *int          `json:"next"`
		}
		if err := client.getJSON(fmt.Sprintf("/broker/v1/generations/%s/%s/catalog?page=%d", output, generation, page), &answer); err != nil {
			return nil, err
		}
		all = append(all, answer.Entries...)
		if answer.Next == nil || len(all) > brokerMaxEntries {
			break
		}
		page = *answer.Next
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.order) >= 3 {
		delete(s.catalog, s.order[0])
		s.order = s.order[1:]
	}
	s.catalog[key] = all
	s.order = append(s.order, key)
	return all, nil
}

type browseDir struct {
	Name  string `json:"name"`
	Files int    `json:"files"`
	Bytes int64  `json:"bytes"`
}

type browseFile struct {
	Name string `json:"name"`
	Path string `json:"path"`
	Key  string `json:"key"`
	Size int64  `json:"size"`
	Part string `json:"part,omitempty"`
}

// browse lists one folder of a generation, or finds files by name.
func (s *webServer) browse(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	broker, output, generation := q.Get("broker"), q.Get("output"), q.Get("generation")
	if !brokerName.MatchString(output) || !validGenerationID(generation) {
		webError(w, 400, "invalid output or generation")
		return
	}
	all, err := s.entries(broker, output, generation)
	if err != nil {
		webError(w, 502, err.Error())
		return
	}
	dir := strings.Trim(q.Get("dir"), "/")
	find := strings.ToLower(strings.TrimSpace(q.Get("find")))
	dirs := map[string]*browseDir{}
	files := []browseFile{}
	matches := 0
	for _, e := range all {
		if find != "" {
			if strings.Contains(strings.ToLower(e.Path), find) {
				matches++
				if len(files) < 300 {
					files = append(files, browseFile{Name: path.Base(e.Path), Path: e.Path, Key: e.Key, Size: e.Size, Part: e.Part})
				}
			}
			continue
		}
		rest := e.Path
		if dir != "" {
			if !strings.HasPrefix(e.Path, dir+"/") {
				continue
			}
			rest = e.Path[len(dir)+1:]
		}
		if i := strings.Index(rest, "/"); i >= 0 {
			name := rest[:i]
			d := dirs[name]
			if d == nil {
				d = &browseDir{Name: name}
				dirs[name] = d
			}
			d.Files++
			d.Bytes += e.Size
			continue
		}
		files = append(files, browseFile{Name: rest, Path: e.Path, Key: e.Key, Size: e.Size, Part: e.Part})
	}
	list := []browseDir{}
	for _, d := range dirs {
		list = append(list, *d)
	}
	sort.Slice(list, func(i, j int) bool { return strings.ToLower(list[i].Name) < strings.ToLower(list[j].Name) })
	sort.Slice(files, func(i, j int) bool { return strings.ToLower(files[i].Path) < strings.ToLower(files[j].Path) })
	more := 0
	if find == "" && len(files) > 2000 {
		more = len(files) - 2000
		files = files[:2000]
	}
	webJSON(w, 200, map[string]any{"dir": dir, "dirs": list, "files": files, "matches": matches, "more": more, "total": len(all)})
}

// file streams one published file to the browser as a download.
func (s *webServer) file(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	output, generation, key := q.Get("output"), q.Get("generation"), q.Get("key")
	if !brokerName.MatchString(output) || !validGenerationID(generation) || !validHex(key, 32) {
		http.Error(w, "invalid file", 400)
		return
	}
	client, _, err := s.client(q.Get("broker"))
	if err != nil {
		http.Error(w, err.Error(), 400)
		return
	}
	name := path.Base(q.Get("name"))
	if !portablePath(name) {
		name = "download.bin"
	}
	resp, err := client.do(http.MethodGet, "/broker/v1/generations/"+output+"/"+generation+"/files/"+key+"/content", nil, nil)
	if err != nil {
		http.Error(w, err.Error(), 502)
		return
	}
	defer resp.Body.Close()
	w.Header().Set("Content-Type", "application/octet-stream")
	w.Header().Set("Content-Disposition", "attachment; filename*=UTF-8''"+url.PathEscape(name))
	if n := resp.Header.Get("Content-Length"); n != "" {
		if _, err := strconv.ParseInt(n, 10, 64); err == nil {
			w.Header().Set("Content-Length", n)
		}
	}
	_, _ = io.Copy(w, resp.Body)
}

// launchSecret keeps the launch address stable across restarts, so it can be
// bookmarked; the file sits in the client's own folder, beside its key.
func launchSecret(path string) (string, error) {
	if b, err := os.ReadFile(path); err == nil && validHex(strings.TrimSpace(string(b)), 16) {
		return strings.TrimSpace(string(b)), nil
	}
	secret, err := newIdentity()
	if err != nil {
		return "", err
	}
	if err := os.WriteFile(path, []byte(secret), 0600); err != nil {
		return "", err
	}
	if err := privateDirectory(path); err != nil {
		return "", err
	}
	return secret, nil
}

// serveView serves the web face on a loopback address of this computer.
// ready, when set, receives the launch address (Zerus embeds the page);
// otherwise the default browser opens it.
func serveView(configPath, address string, ready func(string), embedded bool) error {
	host, _, err := net.SplitHostPort(address)
	if err != nil || !net.ParseIP(host).IsLoopback() {
		return errors.New("the web view listens only on a loopback address, e.g. 127.0.0.1:7451")
	}
	cfg, err := loadClientConfig(configPath)
	if err != nil {
		return err
	}
	if err := localPath(cfg.Identity); err != nil {
		return fmt.Errorf("identity: %w", err)
	}
	if _, err := os.Stat(cfg.Identity); os.IsNotExist(err) {
		// A new client gets its key at once: its fingerprint is what an
		// operator admits.
		init := filepath.Join(filepath.Dir(cfg.Identity), "identity-init.json")
		if filepath.Base(cfg.Identity) != "identity" {
			return errors.New("identity must be a folder named identity")
		}
		if err := os.WriteFile(init, []byte("{}"), 0600); err != nil {
			return err
		}
		if err := initializeIdentity(init); err != nil {
			return err
		}
	}
	listener, err := net.Listen("tcp", address)
	if err != nil {
		// Another account of this computer may hold the port: a page of
		// one's own takes a free one instead (web-address.txt names it).
		if listener, err = net.Listen("tcp", net.JoinHostPort(host, "0")); err != nil {
			return err
		}
	}
	token, err := newIdentity()
	if err != nil {
		return err
	}
	launch, err := launchSecret(filepath.Join(filepath.Dir(configPath), "web-launch.key"))
	if err != nil {
		return err
	}
	s := &webServer{path: configPath, launch: launch, token: token, cfg: cfg, clients: map[string]*brokerClient{}, catalog: map[string][]BrokerEntry{}}
	s.origin = "http://" + listener.Addr().String()
	open := s.origin + "/open?k=" + launch
	s.stamp = fileStamp(configPath)
	// Where this account's page runs and which process serves it, for a
	// shortcut that opens it later (it checks that process is its own before
	// it sends the launch secret). A page Zerus embeds ends with Zerus and
	// records nothing.
	addressFile := filepath.Join(filepath.Dir(configPath), "web-address.txt")
	if !embedded {
		_ = os.WriteFile(addressFile, []byte(fmt.Sprintf("%s %d\n", s.origin, os.Getpid())), 0600)
		defer os.Remove(addressFile)
	}
	fmt.Fprintln(os.Stderr, "broker view: "+open+" (Ctrl+C to stop)")
	if ready != nil {
		ready(open)
	} else {
		_ = exec.Command("rundll32.exe", "url.dll,FileProtocolHandler", open).Start()
	}
	server := &http.Server{Handler: s, ReadHeaderTimeout: 5 * time.Second}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	go func() { <-ctx.Done(); server.Close() }()
	if err := server.Serve(listener); err != nil && !errors.Is(err, http.ErrServerClosed) {
		return err
	}
	return nil
}

// endWithParent ends the view when the process that started it is gone.
func endWithParent(pid int) {
	waitProcess(pid)
	os.Exit(0)
}

// accessRemote admits or dismisses an access request on a broker; the broker
// checks that this client is an admin.
func (s *webServer) accessRemote(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Broker      string `json:"broker"`
		Action      string `json:"action"`
		Fingerprint string `json:"fingerprint"`
		Name        string `json:"name,omitempty"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil || (req.Action != "admit" && req.Action != "dismiss") {
		webError(w, 400, "invalid request")
		return
	}
	client, _, err := s.client(req.Broker)
	if err != nil {
		webError(w, 400, err.Error())
		return
	}
	body, _ := json.Marshal(map[string]string{"action": req.Action, "fingerprint": req.Fingerprint, "name": req.Name})
	resp, err := client.do(http.MethodPost, "/broker/v1/access", strings.NewReader(string(body)), map[string]string{"Content-Type": "application/json"})
	if err != nil {
		webError(w, 502, err.Error())
		return
	}
	defer resp.Body.Close()
	var answer map[string]any
	_ = json.NewDecoder(io.LimitReader(resp.Body, 64*1024)).Decode(&answer)
	webJSON(w, 200, answer)
}

// requestRemote asks a broker for access for this computer, named after its
// account and computer.
func (s *webServer) requestRemote(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Broker string `json:"broker"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil {
		webError(w, 400, "invalid request")
		return
	}
	client, _, err := s.client(req.Broker)
	if err != nil {
		webError(w, 400, err.Error())
		return
	}
	host, _ := os.Hostname()
	account := os.Getenv("USERNAME")
	if account == "" {
		account = os.Getenv("USER")
	}
	body, _ := json.Marshal(map[string]string{"name": account + "-" + host})
	resp, err := client.do(http.MethodPost, "/broker/v1/access-request", strings.NewReader(string(body)), map[string]string{"Content-Type": "application/json"})
	if err != nil {
		webError(w, 502, err.Error())
		return
	}
	defer resp.Body.Close()
	var answer map[string]any
	_ = json.NewDecoder(io.LimitReader(resp.Body, 4096)).Decode(&answer)
	webJSON(w, 200, answer)
}
