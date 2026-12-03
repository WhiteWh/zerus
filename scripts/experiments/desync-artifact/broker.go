// Broker pull (docs/superpowers/specs/2026-11-30-broker-pull-design.md): a
// long-lived publisher of output generations that answers each client file
// with same, delta (desync chunks the client lacks, its own file as the seed)
// or full. Generic: outputs, parts and labels are local configuration; no
// project, engine or platform is named here.
package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	d "github.com/folbricht/desync"
	"golang.org/x/sys/windows"
)

const brokerProtocol = 1
const brokerPageEntries = 1000
const brokerMaxPlanFiles = 1000
const brokerBundleBytes = 64 * MiB
const brokerBundleFiles = 1000
const brokerSmallFile = 1 * MiB
const brokerDefaultAverage = 256 * 1024
const brokerMaxEntries = 4000000
const brokerKeyRecord = 40

var brokerName = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`)
var brokerLabel = regexp.MustCompile(`^[a-z0-9][a-z0-9_.-]{0,31}$`)
var zenName = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`)

// BrokerPart names a subset of an output by path prefixes.
type BrokerPart struct {
	Name     string   `json:"name"`
	Prefixes []string `json:"prefixes"`
}

// BrokerOutput is one folder the broker may publish.
type BrokerOutput struct {
	Name    string `json:"name"`
	Path    string `json:"path"`
	Project string `json:"project,omitempty"`
	Average uint64 `json:"average,omitempty"`
	// Storage: "store" (default) keeps the published chunks in the broker's
	// chunk store, so generations outlive the next build; "snapshot" keeps
	// hard links (for producers that replace files); "live" serves the
	// folder itself until it changes.
	Storage string       `json:"storage,omitempty"`
	Parts   []BrokerPart `json:"parts,omitempty"`
	Exclude []string     `json:"exclude,omitempty"`
	// SettleSeconds: a file written more recently is taken as still being
	// written: a chunk store carries its previous version (default 10;
	// -1 publishes every file as it is).
	SettleSeconds int `json:"settle_seconds,omitempty"`
	// Zen (module ue): the output is a broker-owned folder that each
	// publication refills from a Zen oplog (zen oplog mirror) before indexing.
	Zen *BrokerZen `json:"zen,omitempty"`
	// Repo is the source checkout whose branch and commit a publication
	// records (default: the checkout holding the output folder).
	Repo string `json:"repo,omitempty"`
	// Kind: build, binaries, cooked or other. Include keeps only matching
	// files ("Binaries/**", "Plugins/*/Binaries/**"). Sources name every
	// checkout the output is built from, the primary first.
	Kind    string            `json:"kind,omitempty"`
	Include []string          `json:"include,omitempty"`
	Sources []BrokerSourceRef `json:"sources,omitempty"`
	// A publication that brings far more new data than its change should is
	// held: clients do not get it until broker-confirm. HoldNewGB holds one
	// with more new data than this against the previous generation;
	// HoldReuseBelow one reusing less than this percentage of its bytes.
	HoldNewGB      float64 `json:"hold_new_gb,omitempty"`
	HoldReuseBelow float64 `json:"hold_reuse_below,omitempty"`
}

// BrokerZen names the zen tool, the server and the oplog a cook wrote.
type BrokerZen struct {
	Exe     string `json:"exe"`
	Host    string `json:"host,omitempty"`
	Project string `json:"project"`
	Oplog   string `json:"oplog"`
}

// BrokerConfig is the broker computer's local configuration.
type BrokerConfig struct {
	State    string         `json:"state"`
	Identity string         `json:"identity"`
	Listen   []string       `json:"listen"`
	Outputs  []BrokerOutput `json:"outputs"`
	// A file whose reusable share is below this fraction travels whole.
	FullBelowReuse float64 `json:"full_below_reuse,omitempty"`
	Retain         int     `json:"retain,omitempty"`
	Workers        int     `json:"workers,omitempty"`
	Memory         int64   `json:"memory_bytes,omitempty"`
	// Modules switch engine-specific knowledge on; none changes the protocol.
	Modules map[string]json.RawMessage `json:"modules,omitempty"`
	Access  *BrokerAccess              `json:"access,omitempty"`
	// Store is the chunk store of "store" outputs (default STATE\store), on
	// any local drive; StoreLimitGB bounds it by dropping the oldest
	// generations (one per output is always kept).
	Store         string  `json:"store,omitempty"`
	StoreLimitGB  float64 `json:"store_limit_gb,omitempty"`
	StoreCompress *bool   `json:"store_compress,omitempty"`
	// Devices tests run on (consoles, test computers, phones), reserved
	// while a test or a person uses them.
	Devices []BrokerDevice `json:"devices,omitempty"`
	// DeviceGroups lists device groups the page shows even when empty.
	DeviceGroups []string `json:"device_groups,omitempty"`
}

// BrokerEntry is one published file as clients see it.
type BrokerEntry struct {
	Path     string `json:"path"`
	Key      string `json:"key"`
	Size     int64  `json:"size"`
	SHA256   string `json:"sha256"`
	Chunks   int    `json:"chunks"`
	Modified int64  `json:"modified"`
	Part     string `json:"part,omitempty"`
}

// brokerPrivate is the publisher-only record of an entry's source.
type brokerPrivate struct {
	Path     string `json:"path"`
	Identity string `json:"identity"`
	Size     int64  `json:"size"`
	Written  int64  `json:"written"`
	SHA256   string `json:"sha256"`
	Chunks   int    `json:"chunks"`
}

type BrokerPartStat struct {
	Files int   `json:"files"`
	Bytes int64 `json:"bytes"`
}

// BrokerGeneration describes one immutable published state of an output.
type BrokerGeneration struct {
	Protocol    int                       `json:"protocol"`
	ID          string                    `json:"id"`
	Output      string                    `json:"output"`
	Created     string                    `json:"created"`
	Files       int                       `json:"files"`
	Bytes       int64                     `json:"bytes"`
	Pages       int                       `json:"pages"`
	Average     uint64                    `json:"average"`
	Storage     string                    `json:"storage"`
	Carried     int                       `json:"carried,omitempty"`
	Source      BrokerSource              `json:"source"`
	Sources     map[string]BrokerSource   `json:"sources,omitempty"`
	Kind        string                    `json:"kind,omitempty"`
	Labels      map[string]string         `json:"labels,omitempty"`
	Parts       map[string]BrokerPartStat `json:"parts,omitempty"`
	State       string                    `json:"state"`
	StaleReason string                    `json:"stale_reason,omitempty"`
	// Parent is the previous generation this one was compared with;
	// NewBytes is the data a client holding the parent downloads (its
	// files' chunks the parent's same files lack).
	Parent   string `json:"parent,omitempty"`
	NewBytes *int64 `json:"new_bytes,omitempty"`
	// Held says why a publication waits for broker-confirm (state "held").
	Held string `json:"held,omitempty"`
}

type brokerPage struct {
	Entries []BrokerEntry `json:"entries"`
}

type brokerPrivatePage struct {
	Root    string          `json:"root"`
	Entries []brokerPrivate `json:"entries"`
}

func (c *BrokerConfig) normalize() error {
	if c.State == "" {
		return errors.New("broker configuration needs a state folder")
	}
	if err := localPath(c.State); err != nil {
		return fmt.Errorf("state: %w", err)
	}
	if c.Identity != "" {
		if err := localPath(c.Identity); err != nil {
			return fmt.Errorf("identity: %w", err)
		}
	}
	if c.FullBelowReuse == 0 {
		c.FullBelowReuse = 0.3
	}
	if c.FullBelowReuse < 0 || c.FullBelowReuse > 1 {
		return errors.New("full_below_reuse must be between 0 and 1")
	}
	if c.Store == "" {
		c.Store = filepath.Join(c.State, "store")
	}
	if err := localPath(c.Store); err != nil {
		return fmt.Errorf("store: %w", err)
	}
	if c.StoreLimitGB < 0 {
		return errors.New("store_limit_gb must be positive")
	}
	if c.Retain == 0 {
		c.Retain = 2
	}
	if c.Retain < 1 || c.Retain > 100 {
		return errors.New("retain must be between 1 and 100")
	}
	if c.Workers == 0 {
		c.Workers = 4
	}
	if c.Workers < 1 || c.Workers > 32 {
		return errors.New("workers must be between 1 and 32")
	}
	if c.Access != nil {
		if err := localPath(c.Access.Policy); err != nil {
			return fmt.Errorf("access policy: %w", err)
		}
		if c.Access.Operator == "" {
			return errors.New("access needs the operator's SID")
		}
	}
	if err := validateDevices(c); err != nil {
		return err
	}
	seen := map[string]bool{}
	for i := range c.Outputs {
		o := &c.Outputs[i]
		if !brokerName.MatchString(o.Name) || seen[strings.ToLower(o.Name)] {
			return fmt.Errorf("output name %q is invalid or repeated", o.Name)
		}
		seen[strings.ToLower(o.Name)] = true
		if err := localPath(o.Path); err != nil {
			return fmt.Errorf("output %s: %w", o.Name, err)
		}
		if c.Access != nil && !accessName(o.Project) {
			return fmt.Errorf("output %s: with an access policy every output names its project", o.Name)
		}
		if o.Average == 0 {
			o.Average = brokerDefaultAverage
		}
		if o.Storage == "" {
			o.Storage = "store"
		}
		if err := validateKinds(o); err != nil {
			return err
		}
		if o.Repo != "" {
			if err := localPath(o.Repo); err != nil {
				return fmt.Errorf("output %s: repo: %w", o.Name, err)
			}
		}
		if o.Zen != nil {
			if _, ok := c.Modules["ue"]; !ok {
				return fmt.Errorf("output %s: a zen source needs the ue module", o.Name)
			}
			if err := localPath(o.Zen.Exe); err != nil || !strings.EqualFold(filepath.Ext(o.Zen.Exe), ".exe") && !strings.EqualFold(filepath.Ext(o.Zen.Exe), ".bat") {
				return fmt.Errorf("output %s: zen.exe must be an absolute local path", o.Name)
			}
			if !zenName.MatchString(o.Zen.Project) || !zenName.MatchString(o.Zen.Oplog) || (o.Zen.Host != "" && !strings.HasPrefix(o.Zen.Host, "http://127.0.0.1:") && !strings.HasPrefix(o.Zen.Host, "http://localhost:")) {
				return fmt.Errorf("output %s: zen project, oplog or local host is invalid", o.Name)
			}
		}
		if o.SettleSeconds == 0 {
			o.SettleSeconds = 10
		}
		if o.HoldNewGB < 0 || o.HoldReuseBelow < 0 || o.HoldReuseBelow > 100 {
			return fmt.Errorf("output %s: hold_new_gb must be positive and hold_reuse_below 0..100", o.Name)
		}
		if o.SettleSeconds < -1 || o.SettleSeconds > 3600 {
			return fmt.Errorf("output %s: settle_seconds is -1..3600", o.Name)
		}
		if o.Storage != "store" && o.Storage != "snapshot" && o.Storage != "live" {
			return fmt.Errorf("output %s: storage is store, snapshot or live", o.Name)
		}
		if o.Average < 4096 || o.Average > 4*uint64(MiB) {
			return fmt.Errorf("output %s: average must be 4 KiB..4 MiB", o.Name)
		}
		parts := map[string]bool{}
		for _, p := range o.Parts {
			if !brokerName.MatchString(p.Name) || parts[p.Name] || len(p.Prefixes) == 0 {
				return fmt.Errorf("output %s: part %q is invalid", o.Name, p.Name)
			}
			parts[p.Name] = true
			for _, prefix := range p.Prefixes {
				if !portablePath(strings.TrimSuffix(prefix, "/")) {
					return fmt.Errorf("output %s: part %s prefix %q is not a relative path", o.Name, p.Name, prefix)
				}
			}
		}
		for _, entry := range o.Exclude {
			plain := !strings.Contains(entry, "*") && portablePath(strings.TrimSuffix(entry, "/"))
			pattern := strings.Contains(entry, "*") && !strings.ContainsAny(entry, `\:`) && !strings.HasPrefix(entry, "/") && !strings.Contains(entry, "..")
			if !plain && !pattern {
				return fmt.Errorf("output %s: exclude %q is not a relative path or pattern", o.Name, entry)
			}
		}
	}
	for _, address := range c.Listen {
		if err := overlayAddress(address, false); err != nil {
			return fmt.Errorf("listen %s: %w", address, err)
		}
	}
	return nil
}

func (c *BrokerConfig) output(name string) (*BrokerOutput, error) {
	for i := range c.Outputs {
		if c.Outputs[i].Name == name {
			return &c.Outputs[i], nil
		}
	}
	return nil, fmt.Errorf("unknown output %q", name)
}

func hasPrefixPath(path, prefix string) bool {
	prefix = strings.TrimSuffix(prefix, "/")
	return strings.EqualFold(path, prefix) || (len(path) > len(prefix) && strings.EqualFold(path[:len(prefix)], prefix) && path[len(prefix)] == '/')
}

func (o *BrokerOutput) partOf(path string) string {
	for _, p := range o.Parts {
		for _, prefix := range p.Prefixes {
			if hasPrefixPath(path, prefix) {
				return p.Name
			}
		}
	}
	return ""
}

// excluded: a plain entry excludes a folder or file by prefix, an entry with
// "*" is a pattern ("**/*.pdb").
func (o *BrokerOutput) excluded(path string) bool {
	for _, entry := range o.Exclude {
		if strings.Contains(entry, "*") {
			if matchGlob(entry, path) {
				return true
			}
		} else if hasPrefixPath(path, entry) {
			return true
		}
	}
	return false
}

// overlayAddress admits literal private-network addresses of every common
// overlay: RFC 1918 and loopback IPv4, the shared 100.64.0.0/10 range used by
// several mesh networks, and IPv6 loopback or unique-local addresses. Public
// and unspecified addresses, names and implicit ports are refused.
func overlayAddress(address string, allowZero bool) error {
	host, port, err := net.SplitHostPort(address)
	if err != nil {
		return errors.New("needs a literal address and port")
	}
	ip := net.ParseIP(host)
	n, err := strconv.Atoi(port)
	if err != nil || n < 0 || (!allowZero && n == 0) || n > 65535 || strconv.Itoa(n) != port || ip == nil || ip.IsUnspecified() {
		return errors.New("needs a literal address and explicit port")
	}
	if v4 := ip.To4(); v4 != nil {
		if ip.IsPrivate() || ip.IsLoopback() || (v4[0] == 100 && v4[1]&0xc0 == 64) {
			return nil
		}
		return errors.New("address is not on a private network")
	}
	if ip.IsLoopback() || (len(ip) == net.IPv6len && ip[0]&0xfe == 0xfc) {
		return nil
	}
	return errors.New("address is not on a private network")
}

// brokerIdentity names a file's native object and last write without
// refusing hard links (snapshot generations link their sources).
func brokerIdentity(f *os.File) (string, int64, error) {
	var info windows.ByHandleFileInformation
	if err := windows.GetFileInformationByHandle(windows.Handle(f.Fd()), &info); err != nil {
		return "", 0, err
	}
	if info.FileAttributes&windows.FILE_ATTRIBUTE_REPARSE_POINT != 0 {
		return "", 0, errors.New("reparse points are not published")
	}
	written := int64(uint64(info.LastWriteTime.HighDateTime)<<32 | uint64(info.LastWriteTime.LowDateTime))
	return fmt.Sprintf("%08x:%08x%08x", info.VolumeSerialNumber, info.FileIndexHigh, info.FileIndexLow), written, nil
}

func setWritten(path string, written int64) error {
	if written <= 0 {
		return nil
	}
	name, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return err
	}
	h, err := windows.CreateFile(name, windows.FILE_WRITE_ATTRIBUTES, windows.FILE_SHARE_READ|windows.FILE_SHARE_WRITE|windows.FILE_SHARE_DELETE, nil, windows.OPEN_EXISTING, windows.FILE_FLAG_OPEN_REPARSE_POINT, 0)
	if err != nil {
		return err
	}
	defer windows.CloseHandle(h)
	t := windows.Filetime{LowDateTime: uint32(written), HighDateTime: uint32(written >> 32)}
	return windows.SetFileTime(h, nil, nil, &t)
}

func entryKey(path string) string { return sumBytes([]byte(path)) }

// ---- generation storage ----

type brokerStore struct {
	root       string
	chunks     *d.LocalStore
	converters d.Converters
}

// storeChunk writes a chunk as desync's LocalStore does, through a temporary
// file renamed into place, except that a chunk already in place counts as
// stored. A chunk's name is the hash of its contents, so a copy another worker
// or an earlier publication wrote is the same chunk; Windows refuses to rename
// over it while a reader holds it open or another rename is replacing it.
func (s brokerStore) storeChunk(chunk *d.Chunk) (written bool, err error) {
	id := chunk.ID()
	name := id.String()
	dir := filepath.Join(s.chunks.Base, name[:4])
	path := filepath.Join(dir, name) + s.converters.StorageExtension()
	b, err := chunk.Storage(s.converters)
	if err != nil {
		return false, err
	}
	if err := os.MkdirAll(dir, 0755); err != nil {
		return false, err
	}
	tmp, err := os.CreateTemp(dir, ".tmp-cacnk")
	if err != nil {
		return false, err
	}
	_, err = tmp.Write(b)
	if cerr := tmp.Close(); err == nil {
		err = cerr
	}
	if err == nil {
		err = os.Rename(tmp.Name(), path)
	}
	if err == nil {
		return true, nil
	}
	_ = os.Remove(tmp.Name())
	if stored, gerr := s.chunks.GetChunk(id); gerr == nil && stored != nil {
		return false, nil // GetChunk verified the copy in place against its name
	}
	return false, err
}

// newBrokerStore opens the state and the chunk store of a configuration.
func newBrokerStore(cfg *BrokerConfig) (brokerStore, error) {
	s := brokerStore{root: cfg.State}
	if err := os.MkdirAll(cfg.Store, 0700); err != nil {
		return s, err
	}
	opt := d.NewStoreOptionsWithDefaults()
	opt.Uncompressed = cfg.StoreCompress != nil && !*cfg.StoreCompress
	local, err := d.NewLocalStore(cfg.Store, opt)
	if err != nil {
		return s, err
	}
	if s.converters, err = opt.StorageConverters(); err != nil {
		return s, err
	}
	s.chunks = &local
	return s, nil
}

func (s brokerStore) outputDir(output string) string {
	return filepath.Join(s.root, "outputs", output)
}

func (s brokerStore) generationDir(output, id string) string {
	return filepath.Join(s.outputDir(output), "generations", id)
}

func validGenerationID(id string) bool {
	if len(id) != 25 || id[16] != '-' {
		return false
	}
	return validHex(id[:16], 8) && validHex(id[17:], 4)
}

func newGenerationID(now time.Time) (string, error) {
	b, err := newIdentity()
	if err != nil {
		return "", err
	}
	return fmt.Sprintf("%016x-%s", now.UnixNano(), b[:8]), nil
}

func readJSONFile(path string, limit int64, value any) error {
	f, err := os.Open(path)
	if err != nil {
		return err
	}
	defer f.Close()
	b, err := io.ReadAll(io.LimitReader(f, limit+1))
	if err != nil {
		return err
	}
	if int64(len(b)) > limit {
		return errors.New("record exceeds limit")
	}
	return json.Unmarshal(bytes.TrimPrefix(b, []byte("\xef\xbb\xbf")), value)
}

func writeJSONFile(path string, value any) error {
	b, err := json.Marshal(value)
	if err != nil {
		return err
	}
	f, err := os.CreateTemp(filepath.Dir(path), filepath.Base(path)+".next-*")
	if err != nil {
		return err
	}
	tmp := f.Name()
	defer os.Remove(tmp) // gone after the rename; left only by a failure
	_, err = f.Write(b)
	if err == nil {
		err = f.Sync()
	}
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

// generations lists an output's ready generations, newest first.
func (s brokerStore) generations(output string) ([]BrokerGeneration, error) {
	entries, err := os.ReadDir(filepath.Join(s.outputDir(output), "generations"))
	if os.IsNotExist(err) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var list []BrokerGeneration
	for _, e := range entries {
		if !e.IsDir() || !validGenerationID(e.Name()) {
			continue
		}
		g, err := s.generation(output, e.Name())
		if err == nil {
			list = append(list, g)
		}
	}
	sort.Slice(list, func(i, j int) bool { return list[i].ID > list[j].ID })
	return list, nil
}

func (s brokerStore) generation(output, id string) (BrokerGeneration, error) {
	var g BrokerGeneration
	if !brokerName.MatchString(output) || !validGenerationID(id) {
		return g, errors.New("unknown generation")
	}
	dir := s.generationDir(output, id)
	if err := readJSONFile(filepath.Join(dir, "generation.json"), MiB, &g); err != nil {
		return g, errors.New("unknown generation")
	}
	var stale struct {
		Reason string `json:"reason"`
	}
	if readJSONFile(filepath.Join(dir, "stale.json"), 64*1024, &stale) == nil {
		g.State = "stale"
		g.StaleReason = stale.Reason
	} else if readJSONFile(filepath.Join(dir, "held.json"), 64*1024, &stale) == nil {
		g.State = "held"
		g.Held = stale.Reason
	}
	return g, nil
}

func (s brokerStore) markStale(output, id, reason string) {
	path := filepath.Join(s.generationDir(output, id), "stale.json")
	if _, err := os.Stat(path); err == nil {
		return
	}
	_ = writeJSONFile(path, map[string]string{"reason": reason, "at": time.Now().UTC().Format(time.RFC3339)})
}

// ---- an open generation: pages, key lookup and sources ----

type brokerGen struct {
	store   brokerStore
	meta    BrokerGeneration
	dir     string
	keys    string
	count   int
	bounds  []string
	mu      sync.Mutex
	pages   map[int]*brokerPage
	privs   map[int]*brokerPrivatePage
	order   []int
	srcRoot string
}

func (s brokerStore) open(output, id string) (*brokerGen, error) {
	meta, err := s.generation(output, id)
	if err != nil {
		return nil, err
	}
	dir := s.generationDir(output, id)
	var bounds []string
	if err := readJSONFile(filepath.Join(dir, "bounds.json"), 256*MiB, &bounds); err != nil || len(bounds) != meta.Pages {
		return nil, errors.New("generation bounds unavailable")
	}
	// No file stays open: a publication may retire this folder at any time.
	keys := filepath.Join(dir, "keys.bin")
	info, err := os.Stat(keys)
	if err != nil || info.Size() != int64(meta.Files)*brokerKeyRecord {
		return nil, errors.New("generation keys unavailable")
	}
	return &brokerGen{store: s, meta: meta, dir: dir, keys: keys, count: meta.Files, bounds: bounds,
		pages: map[int]*brokerPage{}, privs: map[int]*brokerPrivatePage{}}, nil
}

func (g *brokerGen) Close() {}

func pageName(n int) string { return fmt.Sprintf("%06d.json", n) }

func (g *brokerGen) page(n int) (*brokerPage, *brokerPrivatePage, error) {
	if n < 0 || n >= g.meta.Pages {
		return nil, nil, errors.New("page out of range")
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	if p, ok := g.pages[n]; ok {
		return p, g.privs[n], nil
	}
	var p brokerPage
	var q brokerPrivatePage
	if err := readJSONFile(filepath.Join(g.dir, "pages", pageName(n)), 64*MiB, &p); err != nil {
		return nil, nil, errors.New("page unavailable")
	}
	if err := readJSONFile(filepath.Join(g.dir, "private", pageName(n)), 64*MiB, &q); err != nil || len(q.Entries) != len(p.Entries) {
		return nil, nil, errors.New("page unavailable")
	}
	if len(g.order) >= 8 {
		delete(g.pages, g.order[0])
		delete(g.privs, g.order[0])
		g.order = g.order[1:]
	}
	g.pages[n], g.privs[n] = &p, &q
	g.order = append(g.order, n)
	return &p, &q, nil
}

// byKey finds an entry by its key with a binary search of keys.bin.
func (g *brokerGen) byKey(key string) (BrokerEntry, brokerPrivate, string, error) {
	want, err := hex.DecodeString(key)
	if err != nil || len(want) != 32 {
		return BrokerEntry{}, brokerPrivate{}, "", errors.New("unknown file")
	}
	keys, err := os.Open(g.keys)
	if err != nil {
		return BrokerEntry{}, brokerPrivate{}, "", errors.New("generation is no longer available")
	}
	defer keys.Close()
	lo, hi := 0, g.count
	record := make([]byte, brokerKeyRecord)
	for lo < hi {
		mid := (lo + hi) / 2
		if _, err := keys.ReadAt(record, int64(mid)*brokerKeyRecord); err != nil {
			return BrokerEntry{}, brokerPrivate{}, "", err
		}
		switch c := strings.Compare(string(record[:32]), string(want)); {
		case c == 0:
			page := int(binary.BigEndian.Uint32(record[32:36]))
			pos := int(binary.BigEndian.Uint32(record[36:40]))
			p, q, err := g.page(page)
			if err != nil || pos >= len(p.Entries) {
				return BrokerEntry{}, brokerPrivate{}, "", errors.New("unknown file")
			}
			return p.Entries[pos], q.Entries[pos], q.Root, nil
		case c < 0:
			lo = mid + 1
		default:
			hi = mid
		}
	}
	return BrokerEntry{}, brokerPrivate{}, "", errors.New("unknown file")
}

// byPath finds an entry by its published path.
func (g *brokerGen) byPath(path string) (BrokerEntry, bool) {
	n := sort.Search(len(g.bounds), func(i int) bool { return g.bounds[i] > path }) - 1
	if n < 0 {
		return BrokerEntry{}, false
	}
	p, _, err := g.page(n)
	if err != nil {
		return BrokerEntry{}, false
	}
	i := sort.Search(len(p.Entries), func(i int) bool { return p.Entries[i].Path >= path })
	if i < len(p.Entries) && p.Entries[i].Path == path {
		return p.Entries[i], true
	}
	return BrokerEntry{}, false
}

func (g *brokerGen) index(key string) (d.Index, error) {
	if !validHex(key, 32) {
		return d.Index{}, errors.New("unknown file")
	}
	return readIndex(filepath.Join(g.dir, "indexes", key+".caibx"))
}

// chunkReader yields verified chunks of one published file.
type chunkReader interface {
	read(c d.IndexChunk, buf []byte) ([]byte, error)
	Close() error
}

// reader opens a published file's chunks: from the chunk store, or from the
// source after checking it is still the object the generation indexed.
// Every served chunk is verified again by its hash.
func (g *brokerGen) reader(e BrokerEntry, p brokerPrivate, root string) (chunkReader, error) {
	if g.meta.Storage == "store" {
		if g.store.chunks == nil {
			return nil, errors.New("generation is no longer available")
		}
		return &storeReader{g: g}, nil
	}
	f, err := os.Open(filepath.Join(root, filepath.FromSlash(e.Path)))
	if err != nil {
		g.stale("a published file is missing")
		return nil, errors.New("generation is no longer available")
	}
	id, written, err := brokerIdentity(f)
	info, statErr := f.Stat()
	if err != nil || statErr != nil || id != p.Identity || info.Size() != e.Size || written != p.Written {
		f.Close()
		g.stale("a published file changed")
		return nil, errors.New("generation is no longer available")
	}
	return &fileReader{g: g, f: f}, nil
}

func (g *brokerGen) stale(reason string) {
	g.store.markStale(g.meta.Output, g.meta.ID, reason)
}

type fileReader struct {
	g *brokerGen
	f *os.File
}

func (r *fileReader) Close() error { return r.f.Close() }

func (r *fileReader) read(c d.IndexChunk, buf []byte) ([]byte, error) {
	if c.Size > uint64(len(buf)) {
		buf = make([]byte, c.Size)
	}
	b := buf[:c.Size]
	if _, err := r.f.ReadAt(b, int64(c.Start)); err != nil {
		r.g.stale("a published file became shorter")
		return nil, errors.New("generation is no longer available")
	}
	if sha256.Sum256(b) != c.ID {
		r.g.stale("a published file changed in place")
		return nil, errors.New("generation is no longer available")
	}
	return b, nil
}

type storeReader struct{ g *brokerGen }

func (r *storeReader) Close() error { return nil }

func (r *storeReader) read(c d.IndexChunk, _ []byte) ([]byte, error) {
	chunk, err := r.g.store.chunks.GetChunk(c.ID)
	if err != nil {
		r.g.stale("a stored chunk is missing")
		return nil, errors.New("generation is no longer available")
	}
	b, err := chunk.Data()
	if err != nil || uint64(len(b)) != c.Size || sha256.Sum256(b) != c.ID {
		r.g.stale("a stored chunk is damaged")
		return nil, errors.New("generation is no longer available")
	}
	return b, nil
}
