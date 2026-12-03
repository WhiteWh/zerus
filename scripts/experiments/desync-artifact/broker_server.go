// Broker service: admitted clients read status, catalogs and plans, and fetch
// deltas, whole files, bundles of small files and single chunks.
package main

import (
	"bufio"
	"context"
	"crypto/subtle"
	"crypto/tls"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	d "github.com/folbricht/desync"
)

type BrokerClient struct {
	Name        string `json:"name"`
	Fingerprint string `json:"fingerprint"`
	Added       string `json:"added"`
	// Admin may also delete published generations.
	Admin bool `json:"admin,omitempty"`
}

type brokerClients struct {
	Clients []BrokerClient `json:"clients"`
}

func clientsPath(cfg *BrokerConfig) string { return filepath.Join(cfg.State, "clients.json") }

func loadClients(cfg *BrokerConfig) (brokerClients, error) {
	var c brokerClients
	err := readJSONFile(clientsPath(cfg), 4*MiB, &c)
	if os.IsNotExist(err) {
		return brokerClients{Clients: []BrokerClient{}}, nil
	}
	return c, err
}

type brokerServer struct {
	cfg   *BrokerConfig
	gate  *admission
	store brokerStore
	heavy chan struct{}
	mu    sync.Mutex
	open  map[string]*brokerGen
	used  []string
}

func newBrokerServer(cfg *BrokerConfig, gate *admission, store brokerStore) *brokerServer {
	return &brokerServer{cfg: cfg, gate: gate, store: store, heavy: make(chan struct{}, 8), open: map[string]*brokerGen{}}
}

func (s *brokerServer) gen(output, id string) (*brokerGen, error) {
	key := output + "/" + id
	s.mu.Lock()
	defer s.mu.Unlock()
	if g, ok := s.open[key]; ok {
		return g, nil
	}
	g, err := s.store.open(output, id)
	if err != nil {
		return nil, err
	}
	if len(s.used) >= 8 {
		old := s.used[0]
		s.used = s.used[1:]
		s.open[old].Close()
		delete(s.open, old)
	}
	s.open[key] = g
	s.used = append(s.used, key)
	return g, nil
}

func (s *brokerServer) closeAll() {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, g := range s.open {
		g.Close()
	}
	s.open = map[string]*brokerGen{}
}

func brokerWriteJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}

func brokerFail(w http.ResponseWriter, status int, message string) {
	brokerWriteJSON(w, status, map[string]string{"error": message})
}

func (s *brokerServer) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	parts := strings.Split(strings.Trim(r.URL.Path, "/"), "/")
	if len(parts) < 3 || parts[0] != "broker" || parts[1] != "v1" {
		brokerFail(w, 404, "unknown resource")
		return
	}
	if len(parts) == 3 && parts[2] == "access-request" && r.Method == http.MethodPost {
		s.accessRequest(w, r)
		return
	}
	if !s.gate.connected(r) {
		w.Header().Set("Connection", "close")
		brokerFail(w, 403, "client is not admitted")
		return
	}
	if len(parts) >= 4 && (parts[2] == "outputs" || parts[2] == "generations") {
		o, err := s.cfg.output(parts[3])
		if err != nil || !s.gate.readable(r, o) {
			brokerFail(w, 404, "unknown output")
			return
		}
	}
	switch {
	case len(parts) == 3 && parts[2] == "access" && r.Method == http.MethodPost:
		s.decideAccess(w, r)
	case len(parts) == 3 && parts[2] == "status" && r.Method == http.MethodGet:
		s.status(w, r)
	case len(parts) == 4 && parts[2] == "devices" && r.Method == http.MethodPost:
		s.deviceAction(w, r, parts[3])
	case len(parts) == 5 && parts[2] == "outputs" && parts[4] == "delete" && r.Method == http.MethodPost:
		s.deleteGenerations(w, r, parts[3])
	case len(parts) == 5 && parts[2] == "outputs" && parts[4] == "generations" && r.Method == http.MethodGet:
		list, err := s.store.generations(parts[3])
		if err != nil {
			brokerFail(w, 404, "unknown output")
			return
		}
		if list == nil {
			list = []BrokerGeneration{}
		}
		answer := map[string]any{"generations": list}
		if now := publishingNow(s.cfg); now != nil && now.Output == parts[3] {
			answer["publishing"] = now
		}
		brokerWriteJSON(w, 200, answer)
	case len(parts) >= 6 && parts[2] == "generations":
		g, err := s.gen(parts[3], parts[4])
		if err != nil {
			brokerFail(w, 404, "unknown generation")
			return
		}
		s.generation(w, r, g, parts[5:])
	default:
		brokerFail(w, 404, "unknown resource")
	}
}

func (s *brokerServer) status(w http.ResponseWriter, r *http.Request) {
	type outputStatus struct {
		Name        string             `json:"name"`
		Manage      bool               `json:"manage"`
		Kind        string             `json:"kind"`
		Sources     []string           `json:"sources"`
		Parts       []string           `json:"parts,omitempty"`
		Generations []BrokerGeneration `json:"generations"`
	}
	outputs := []outputStatus{}
	for i := range s.cfg.Outputs {
		o := &s.cfg.Outputs[i]
		if !s.gate.readable(r, o) {
			continue
		}
		list, _ := s.store.generations(o.Name)
		if list == nil {
			list = []BrokerGeneration{}
		}
		var parts []string
		for _, p := range o.Parts {
			parts = append(parts, p.Name)
		}
		var sources []string
		for _, ref := range o.sourceRefs() {
			sources = append(sources, ref.Name)
		}
		outputs = append(outputs, outputStatus{Name: o.Name, Manage: s.gate.manageable(r, o), Kind: o.Kind, Sources: sources, Parts: parts, Generations: list})
	}
	brokerWriteJSON(w, 200, map[string]any{"protocol": brokerProtocol, "product": "hgs-broker", "source_sha256": executorSourceIdentity,
		"outputs": outputs, "jobs": readJobs(s.cfg, 50), "devices": s.devicesFor(r), "device_groups": s.cfg.DeviceGroups, "store_bytes": readStoreSize(s.cfg).Bytes, "store_limit_gb": s.cfg.StoreLimitGB,
		"access_requests": s.requestsFor(r)})
}

func (s *brokerServer) generation(w http.ResponseWriter, r *http.Request, g *brokerGen, rest []string) {
	if fresh, err := s.store.generation(g.meta.Output, g.meta.ID); err != nil || fresh.State != "ready" {
		if fresh.State == "held" {
			brokerFail(w, 409, "generation is held until the broker's admin runs broker-confirm: "+fresh.Held)
			return
		}
		brokerFail(w, 410, "generation is no longer available: "+fresh.StaleReason)
		return
	}
	switch {
	case len(rest) == 1 && rest[0] == "catalog" && r.Method == http.MethodGet:
		n, err := strconv.Atoi(r.URL.Query().Get("page"))
		if r.URL.Query().Get("page") == "" {
			n, err = 0, nil
		}
		if err != nil || n < 0 || (n >= g.meta.Pages && !(n == 0 && g.meta.Pages == 0)) {
			brokerFail(w, 400, "page out of range")
			return
		}
		entries := []BrokerEntry{}
		if g.meta.Pages > 0 {
			p, _, err := g.page(n)
			if err != nil {
				brokerFail(w, 500, "page unavailable")
				return
			}
			entries = p.Entries
		}
		next := any(nil)
		if n+1 < g.meta.Pages {
			next = n + 1
		}
		brokerWriteJSON(w, 200, map[string]any{"generation": g.meta, "entries": entries, "next": next})
	case len(rest) == 1 && rest[0] == "plan" && r.Method == http.MethodPost:
		s.plan(w, r, g)
	case len(rest) == 1 && rest[0] == "bundle" && r.Method == http.MethodPost:
		s.withHeavy(w, func() { s.bundle(w, r, g) })
	case len(rest) >= 3 && rest[0] == "files":
		e, p, root, err := g.byKey(rest[1])
		if err != nil {
			brokerFail(w, 404, "unknown file")
			return
		}
		switch {
		case len(rest) == 3 && rest[2] == "index" && r.Method == http.MethodGet:
			f, err := os.Open(filepath.Join(g.dir, "indexes", e.Key+".caibx"))
			if err != nil {
				brokerFail(w, 500, "index unavailable")
				return
			}
			defer f.Close()
			w.Header().Set("Content-Type", "application/octet-stream")
			_, _ = io.Copy(w, io.LimitReader(f, maxWireIndex))
		case len(rest) == 3 && rest[2] == "delta" && r.Method == http.MethodPost:
			s.withHeavy(w, func() { s.delta(w, r, g, e, p, root) })
		case len(rest) == 3 && rest[2] == "content" && r.Method == http.MethodGet:
			s.withHeavy(w, func() { s.content(w, r, g, e, p, root) })
		case len(rest) == 4 && rest[2] == "chunks" && r.Method == http.MethodGet:
			s.chunk(w, g, e, p, root, rest[3])
		default:
			brokerFail(w, 404, "unknown resource")
		}
	default:
		brokerFail(w, 404, "unknown resource")
	}
}

// brokerWriteIdle bounds one write to a client. A client that stopped
// reading, or a link that died, frees its handler (and the file it streams)
// instead of holding it forever.
var brokerWriteIdle = 2 * time.Minute

type deadlineWriter struct {
	w  http.ResponseWriter
	rc *http.ResponseController
}

func writeWithin(w http.ResponseWriter) *deadlineWriter {
	return &deadlineWriter{w: w, rc: http.NewResponseController(w)}
}

func (d *deadlineWriter) Write(b []byte) (int, error) {
	_ = d.rc.SetWriteDeadline(time.Now().Add(brokerWriteIdle))
	return d.w.Write(b)
}

// clear lifts the deadline, so the kept-alive connection's next request
// starts without it.
func (d *deadlineWriter) clear() { _ = d.rc.SetWriteDeadline(time.Time{}) }

func (s *brokerServer) withHeavy(w http.ResponseWriter, run func()) {
	select {
	case s.heavy <- struct{}{}:
		defer func() { <-s.heavy }()
		run()
	case <-time.After(30 * time.Second):
		brokerFail(w, 429, "broker is busy")
	}
}

// BrokerLocal is a client's description of one of its own files.
type BrokerLocal struct {
	Path   string `json:"path"`
	Size   int64  `json:"size"`
	SHA256 string `json:"sha256,omitempty"`
}

type BrokerAnswer struct {
	Path   string `json:"path"`
	Answer string `json:"answer"`
	Key    string `json:"key,omitempty"`
	Size   int64  `json:"size,omitempty"`
	SHA256 string `json:"sha256,omitempty"`
}

// planAnswer is the decision for one client file against a published entry.
func planAnswer(local BrokerLocal, e BrokerEntry, found bool) string {
	switch {
	case !found:
		return "absent"
	case local.SHA256 != "" && local.SHA256 == e.SHA256 && local.Size == e.Size:
		return "same"
	case local.Size <= 0 || e.Size < brokerSmallFile:
		return "full"
	default:
		return "delta"
	}
}

func (s *brokerServer) plan(w http.ResponseWriter, r *http.Request, g *brokerGen) {
	var body struct {
		Files []BrokerLocal `json:"files"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4*MiB))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&body); err != nil || len(body.Files) > brokerMaxPlanFiles {
		brokerFail(w, 400, "a plan takes up to 1000 files")
		return
	}
	answers := make([]BrokerAnswer, 0, len(body.Files))
	for _, local := range body.Files {
		e, found := g.byPath(local.Path)
		a := BrokerAnswer{Path: local.Path, Answer: planAnswer(local, e, found)}
		if found {
			a.Key, a.Size, a.SHA256 = e.Key, e.Size, e.SHA256
		}
		answers = append(answers, a)
	}
	brokerWriteJSON(w, 200, map[string]any{"files": answers})
}

// delta answers a client's chunk list with the chunks it lacks, or with the
// whole file when too little of it can be reused.
func (s *brokerServer) delta(w http.ResponseWriter, r *http.Request, g *brokerGen, e BrokerEntry, p brokerPrivate, root string) {
	body, err := io.ReadAll(io.LimitReader(r.Body, int64(maxWireChunks)*32+1))
	if err != nil || len(body)%32 != 0 || len(body) > maxWireChunks*32 {
		brokerFail(w, 400, "a delta request is a list of chunk IDs")
		return
	}
	have := make(map[d.ChunkID]struct{}, len(body)/32)
	for i := 0; i < len(body); i += 32 {
		var id d.ChunkID
		copy(id[:], body[i:i+32])
		have[id] = struct{}{}
	}
	idx, err := g.index(e.Key)
	if err != nil {
		brokerFail(w, 500, "index unavailable")
		return
	}
	var missing []d.IndexChunk
	var missingBytes int64
	sent := map[d.ChunkID]bool{}
	for _, c := range idx.Chunks {
		if _, ok := have[c.ID]; ok || sent[c.ID] {
			continue
		}
		sent[c.ID] = true
		missing = append(missing, c)
		missingBytes += int64(c.Size)
	}
	full := e.Size > 0 && float64(e.Size-missingBytes)/float64(e.Size) < s.cfg.FullBelowReuse
	f, err := g.reader(e, p, root)
	if err != nil {
		brokerFail(w, 410, err.Error())
		return
	}
	defer f.Close()
	w.Header().Set("Content-Type", "application/octet-stream")
	send := writeWithin(w)
	defer send.clear()
	out := bufio.NewWriterSize(send, 1<<20)
	defer out.Flush()
	if full {
		header, _ := json.Marshal(map[string]any{"mode": "full", "bytes": e.Size})
		out.Write(append(header, '\n'))
		streamChunks(out, f, idx.Chunks, 0)
		return
	}
	indexFile, err := os.Open(filepath.Join(g.dir, "indexes", e.Key+".caibx"))
	if err != nil {
		brokerFail(w, 500, "index unavailable")
		return
	}
	defer indexFile.Close()
	info, _ := indexFile.Stat()
	header, _ := json.Marshal(map[string]any{"mode": "delta", "index_bytes": info.Size(), "chunks": len(missing), "bytes": missingBytes})
	out.Write(append(header, '\n'))
	if _, err := io.Copy(out, indexFile); err != nil {
		return
	}
	buf := make([]byte, 4*MiB)
	for _, c := range missing {
		b, err := f.read(c, buf)
		if err != nil {
			return // the client sees a truncated stream and fails the file
		}
		var frame [36]byte
		copy(frame[:32], c.ID[:])
		binary.BigEndian.PutUint32(frame[32:], uint32(len(b)))
		out.Write(frame[:])
		if _, err := out.Write(b); err != nil {
			return
		}
	}
}

// streamChunks writes the file's bytes from offset on, each chunk verified.
func streamChunks(out io.Writer, f chunkReader, chunks []d.IndexChunk, offset int64) error {
	buf := make([]byte, 4*MiB)
	i := sort.Search(len(chunks), func(i int) bool { return int64(chunks[i].Start+chunks[i].Size) > offset })
	for ; i < len(chunks); i++ {
		b, err := f.read(chunks[i], buf)
		if err != nil {
			return err
		}
		if skip := offset - int64(chunks[i].Start); skip > 0 {
			b = b[skip:]
		}
		if _, err := out.Write(b); err != nil {
			return err
		}
	}
	return nil
}

// content serves a whole file; "Range: bytes=N-" resumes it.
func (s *brokerServer) content(w http.ResponseWriter, r *http.Request, g *brokerGen, e BrokerEntry, p brokerPrivate, root string) {
	offset := int64(0)
	if rng := r.Header.Get("Range"); rng != "" {
		v := strings.TrimSuffix(strings.TrimPrefix(rng, "bytes="), "-")
		n, err := strconv.ParseInt(v, 10, 64)
		if !strings.HasPrefix(rng, "bytes=") || !strings.HasSuffix(rng, "-") || err != nil || n < 0 || n > e.Size {
			brokerFail(w, 416, "only bytes=N- ranges are served")
			return
		}
		offset = n
	}
	idx, err := g.index(e.Key)
	if err != nil {
		brokerFail(w, 500, "index unavailable")
		return
	}
	f, err := g.reader(e, p, root)
	if err != nil {
		brokerFail(w, 410, err.Error())
		return
	}
	defer f.Close()
	w.Header().Set("Content-Type", "application/octet-stream")
	w.Header().Set("Content-Length", strconv.FormatInt(e.Size-offset, 10))
	if offset > 0 {
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", offset, e.Size-1, e.Size))
		w.WriteHeader(http.StatusPartialContent)
	}
	send := writeWithin(w)
	defer send.clear()
	out := bufio.NewWriterSize(send, 1<<20)
	defer out.Flush()
	streamChunks(out, f, idx.Chunks, offset)
}

// bundle streams several whole files in one response: for each, the key, the
// size and the bytes. Small files over a relayed link need no request each.
func (s *brokerServer) bundle(w http.ResponseWriter, r *http.Request, g *brokerGen) {
	var body struct {
		Keys []string `json:"keys"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 1*MiB))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&body); err != nil || len(body.Keys) == 0 || len(body.Keys) > brokerBundleFiles {
		brokerFail(w, 400, "a bundle takes 1..1000 keys")
		return
	}
	type item struct {
		e    BrokerEntry
		p    brokerPrivate
		root string
	}
	var items []item
	var total int64
	for _, key := range body.Keys {
		e, p, root, err := g.byKey(key)
		if err != nil {
			brokerFail(w, 404, "unknown file")
			return
		}
		total += e.Size
		items = append(items, item{e, p, root})
	}
	if total > brokerBundleBytes {
		brokerFail(w, 413, "a bundle carries up to 64 MiB")
		return
	}
	w.Header().Set("Content-Type", "application/octet-stream")
	send := writeWithin(w)
	defer send.clear()
	out := bufio.NewWriterSize(send, 1<<20)
	defer out.Flush()
	for _, it := range items {
		idx, err := g.index(it.e.Key)
		if err != nil {
			return
		}
		f, err := g.reader(it.e, it.p, it.root)
		if err != nil {
			return
		}
		key, _ := hex.DecodeString(it.e.Key)
		var head [40]byte
		copy(head[:32], key)
		binary.BigEndian.PutUint64(head[32:], uint64(it.e.Size))
		out.Write(head[:])
		err = streamChunks(out, f, idx.Chunks, 0)
		f.Close()
		if err != nil {
			return
		}
	}
}

func (s *brokerServer) chunk(w http.ResponseWriter, g *brokerGen, e BrokerEntry, p brokerPrivate, root, id string) {
	want, err := hex.DecodeString(id)
	if err != nil || len(want) != 32 {
		brokerFail(w, 400, "invalid chunk")
		return
	}
	idx, err := g.index(e.Key)
	if err != nil {
		brokerFail(w, 500, "index unavailable")
		return
	}
	for _, c := range idx.Chunks {
		if subtle.ConstantTimeCompare(c.ID[:], want) != 1 {
			continue
		}
		f, err := g.reader(e, p, root)
		if err != nil {
			brokerFail(w, 410, err.Error())
			return
		}
		defer f.Close()
		b, err := f.read(c, nil)
		if err != nil {
			brokerFail(w, 410, err.Error())
			return
		}
		w.Header().Set("Content-Type", "application/octet-stream")
		w.Header().Set("Content-Length", strconv.Itoa(len(b)))
		_, _ = w.Write(b)
		return
	}
	brokerFail(w, 404, "unknown chunk")
}

// serveBroker runs until the process is stopped, on every configured address.
func serveBroker(cfg *BrokerConfig, ready func([]string)) error {
	return serveBrokerUntil(context.Background(), cfg, ready)
}

func serveBrokerUntil(ctx context.Context, cfg *BrokerConfig, ready func([]string)) error {
	if len(cfg.Listen) == 0 {
		return errors.New("broker configuration lists no listen address")
	}
	if cfg.Identity == "" {
		return errors.New("broker configuration names no identity")
	}
	pair, host, err := loadIdentity(cfg.Identity)
	if err != nil {
		return err
	}
	gate, err := newAdmission(cfg, host)
	if err != nil {
		return err
	}
	if cfg.Memory > 0 {
		setMemoryLimit(cfg.Memory)
	}
	d.Digest = d.SHA256{}
	tlsConfig := &tls.Config{MinVersion: tls.VersionTLS13, Certificates: []tls.Certificate{pair}, ClientAuth: tls.RequireAnyClientCert,
		VerifyConnection: gate.handshake, SessionTicketsDisabled: true}
	store, err := newBrokerStore(cfg)
	if err != nil {
		return err
	}
	server := newBrokerServer(cfg, gate, store)
	defer server.closeAll()
	var listeners []net.Listener
	var addresses []string
	for _, address := range cfg.Listen {
		network := "tcp4"
		if host, _, _ := net.SplitHostPort(address); net.ParseIP(host).To4() == nil {
			network = "tcp6"
		}
		l, err := net.Listen(network, address)
		if err != nil {
			for _, open := range listeners {
				open.Close()
			}
			return fmt.Errorf("listen %s: %w", address, err)
		}
		listeners = append(listeners, tls.NewListener(l, tlsConfig))
		addresses = append(addresses, "https://"+l.Addr().String())
	}
	httpServer := &http.Server{Handler: server, ReadHeaderTimeout: 10 * time.Second, IdleTimeout: 60 * time.Second, MaxHeaderBytes: 8192}
	errs := make(chan error, len(listeners))
	for _, l := range listeners {
		go func(l net.Listener) { errs <- httpServer.Serve(l) }(l)
	}
	if ready != nil {
		ready(addresses)
	}
	// Jobs that hold a device past their limit are ended while the broker
	// runs, so a dead script's device comes free without anyone asking.
	stop := make(chan struct{})
	defer close(stop)
	go func() {
		tick := time.NewTicker(deviceSweepEvery)
		defer tick.Stop()
		for {
			endOverdueDeviceJobs(cfg)
			select {
			case <-stop:
				return
			case <-tick.C:
			}
		}
	}()
	select {
	case <-ctx.Done():
		httpServer.Close()
		return nil
	case err := <-errs:
		httpServer.Close()
		return err
	}
}
