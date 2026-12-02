// Broker publication: index an output folder into a new immutable generation.
// With "store" storage the chunks go into the broker's chunk store, so the
// generation stays servable while the next build rewrites the folder.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	d "github.com/folbricht/desync"
	"golang.org/x/sys/windows"
)

type BrokerPublished struct {
	Output     string `json:"output"`
	Generation string `json:"generation"`
	Files      int    `json:"files"`
	Bytes      int64  `json:"bytes"`
	Indexed    int    `json:"indexed"`
	Reused     int    `json:"reused"`
	Carried    int    `json:"carried,omitempty"`
	Skipped    int    `json:"skipped,omitempty"`
	StoredGB   string `json:"stored_new,omitempty"`
	Pruned     int    `json:"pruned"`
	StoreGB    string `json:"store_size,omitempty"`
	Branch     string `json:"branch"`
	Commit     string `json:"commit,omitempty"`
	Dirty      bool   `json:"dirty,omitempty"`
}

// listOutput returns the output's file paths, sorted, below its root.
func listOutput(o *BrokerOutput) ([]string, error) {
	var paths []string
	lower := map[string]bool{}
	err := filepath.WalkDir(o.Path, func(path string, e fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if path == o.Path {
			return nil
		}
		rel, err := filepath.Rel(o.Path, path)
		if err != nil {
			return err
		}
		rel = filepath.ToSlash(rel)
		if o.excluded(rel) || (e.IsDir() && !o.mayInclude(rel)) {
			if e.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if !e.IsDir() && !o.included(rel) {
			return nil
		}
		if !portablePath(rel) {
			return fmt.Errorf("unsupported path in output: %q", rel)
		}
		key := strings.ToLower(rel)
		if lower[key] {
			return fmt.Errorf("paths differ only by case: %q", rel)
		}
		lower[key] = true
		switch {
		case e.IsDir():
			return nil
		case e.Type().IsRegular():
			if len(paths) >= brokerMaxEntries {
				return errors.New("output has too many files")
			}
			paths = append(paths, rel)
			return nil
		default:
			return fmt.Errorf("links and special files are not published: %q", rel)
		}
	})
	if err != nil {
		return nil, err
	}
	sort.Strings(paths)
	return paths, nil
}

// indexFile chunks a file with the broker's parameters and hashes it whole;
// keep, when set, receives every chunk (the chunk store).
func indexFile(f *os.File, size int64, average uint64, keep func(d.ChunkID, []byte) error) (d.Index, string, error) {
	h := sha256.New()
	reader := io.TeeReader(io.NewSectionReader(f, 0, size), h)
	idx := d.Index{Index: d.FormatIndex{
		FeatureFlags: d.CaFormatExcludeFile | d.CaFormatExcludeNoDump,
		ChunkSizeMin: average / 4, ChunkSizeAvg: average, ChunkSizeMax: average * 4,
	}}
	chunker, err := d.NewChunker(reader, average/4, average, average*4)
	if err != nil {
		return idx, "", err
	}
	for {
		offset, data, err := chunker.Next()
		if err != nil {
			return idx, "", err
		}
		if len(data) == 0 {
			break
		}
		if len(idx.Chunks) >= maxWireChunks {
			return idx, "", errors.New("a file has too many chunks; raise the output's average")
		}
		id := d.Digest.Sum(data)
		if keep != nil {
			if err := keep(id, data); err != nil {
				return idx, "", err
			}
		}
		idx.Chunks = append(idx.Chunks, d.IndexChunk{ID: id, Start: offset, Size: uint64(len(data))})
	}
	return idx, hex.EncodeToString(h.Sum(nil)), nil
}

func saveIndex(path string, idx d.Index) error {
	f, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	_, err = idx.WriteTo(f)
	if err == nil {
		err = f.Sync()
	}
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	return err
}

// previousSources walks the newest generation's pages in path order, so a
// new publication reuses indexes of unchanged files and, in a chunk store,
// carries a file the producer is still writing.
type previousSources struct {
	gen   *brokerGen
	page  int
	pos   int
	cur   *brokerPrivatePage
	pub   *brokerPage
	ready bool
}

type previousFile struct {
	private brokerPrivate
	entry   BrokerEntry
	index   string
	stored  bool
}

func (p *previousSources) find(path string) (previousFile, bool) {
	if p == nil || p.gen == nil {
		return previousFile{}, false
	}
	for {
		if p.cur == nil || p.pos >= len(p.cur.Entries) {
			if p.ready {
				p.page++
			}
			p.ready = true
			if p.page >= p.gen.meta.Pages {
				return previousFile{}, false
			}
			pub, q, err := p.gen.page(p.page)
			if err != nil {
				return previousFile{}, false
			}
			p.cur, p.pub, p.pos = q, pub, 0
			continue
		}
		e := p.cur.Entries[p.pos]
		if e.Path < path {
			p.pos++
			continue
		}
		if e.Path == path {
			found := previousFile{private: e, entry: p.pub.Entries[p.pos], index: filepath.Join(p.gen.dir, "indexes", entryKey(path)+".caibx"),
				stored: p.gen.meta.Storage == "store"}
			p.pos++
			return found, true
		}
		return previousFile{}, false
	}
}

// clientsLock serializes changes of the client list across processes (the
// broker admitting from a page, broker-access from a shell). The lock file
// goes away with its handle, so a process that dies frees it.
func clientsLock(cfg *BrokerConfig) (func(), error) {
	name, err := windows.UTF16PtrFromString(filepath.Join(cfg.State, "clients.lock"))
	if err != nil {
		return nil, err
	}
	deadline := time.Now().Add(30 * time.Second)
	for {
		h, err := windows.CreateFile(name, windows.GENERIC_READ|windows.GENERIC_WRITE, 0, nil, windows.OPEN_ALWAYS,
			windows.FILE_ATTRIBUTE_NORMAL|windows.FILE_FLAG_DELETE_ON_CLOSE, 0)
		if err == nil {
			return func() { windows.CloseHandle(h) }, nil
		}
		if time.Now().After(deadline) {
			return nil, errors.New("the client list stayed locked for 30 seconds")
		}
		time.Sleep(50 * time.Millisecond)
	}
}

// brokerPublishing is what the publication lock says about its holder: the
// output being published ("" for a store cleanup) and since when (UTC).
type brokerPublishing struct {
	Output  string `json:"output"`
	Started string `json:"started"`
}

// storeLock serializes publications and store cleanup across processes: a
// cleanup must never remove chunks of a publication still in progress. The
// lock file holds a brokerPublishing that readers may see while it is held;
// it disappears with its holder, also when that process dies.
func storeLock(cfg *BrokerConfig, output string, log io.Writer) (func(), error) {
	path := filepath.Join(cfg.State, "publish.lock")
	name, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return nil, err
	}
	deadline := time.Now().Add(6 * time.Hour)
	said := false
	for {
		h, err := windows.CreateFile(name, windows.GENERIC_READ|windows.GENERIC_WRITE, windows.FILE_SHARE_READ|windows.FILE_SHARE_DELETE,
			nil, windows.OPEN_ALWAYS, windows.FILE_ATTRIBUTE_NORMAL|windows.FILE_FLAG_DELETE_ON_CLOSE, 0)
		if err == nil {
			state, _ := json.Marshal(brokerPublishing{Output: output, Started: time.Now().UTC().Format(time.RFC3339)})
			var written uint32
			_ = windows.SetEndOfFile(h)
			_ = windows.WriteFile(h, state, &written, nil)
			return func() { windows.CloseHandle(h) }, nil
		}
		if time.Now().After(deadline) {
			return nil, errors.New("another publication held the broker for six hours")
		}
		if !said && log != nil {
			fmt.Fprintln(log, "waiting for another publication to finish")
			said = true
		}
		time.Sleep(2 * time.Second)
	}
}

// publishingNow reads the publication lock: what is being published, if
// anything.
func publishingNow(cfg *BrokerConfig) *brokerPublishing {
	name, err := windows.UTF16PtrFromString(filepath.Join(cfg.State, "publish.lock"))
	if err != nil {
		return nil
	}
	h, err := windows.CreateFile(name, windows.GENERIC_READ, windows.FILE_SHARE_READ|windows.FILE_SHARE_WRITE|windows.FILE_SHARE_DELETE,
		nil, windows.OPEN_EXISTING, windows.FILE_ATTRIBUTE_NORMAL, 0)
	if err != nil {
		return nil
	}
	defer windows.CloseHandle(h)
	buf := make([]byte, 4096)
	var n uint32
	if windows.ReadFile(h, buf, &n, nil) != nil || n == 0 {
		return nil
	}
	var state brokerPublishing
	if json.Unmarshal(buf[:n], &state) != nil || state.Started == "" {
		return nil
	}
	return &state
}

type storeSize struct {
	Bytes int64 `json:"bytes"`
	Exact bool  `json:"exact"`
}

func storeSizePath(cfg *BrokerConfig) string { return filepath.Join(cfg.State, "store-size.json") }

func readStoreSize(cfg *BrokerConfig) storeSize {
	var s storeSize
	_ = readJSONFile(storeSizePath(cfg), 4096, &s)
	return s
}

func gb(n int64) string { return fmt.Sprintf("%.2f GB", float64(n)/1e9) }

func publishOutput(cfg *BrokerConfig, name string, labels map[string]string) (BrokerPublished, error) {
	return publishOutputLog(cfg, name, labels, nil)
}

func publishOutputLog(cfg *BrokerConfig, name string, labels map[string]string, log io.Writer) (BrokerPublished, error) {
	var result BrokerPublished
	o, err := cfg.output(name)
	if err != nil {
		return result, err
	}
	for k, v := range labels {
		if !brokerLabel.MatchString(k) || len(v) > 200 || strings.ContainsAny(v, "\r\n\x00") {
			return result, fmt.Errorf("label %q is invalid", k)
		}
	}
	d.Digest = d.SHA256{}
	if err := os.MkdirAll(cfg.State, 0700); err != nil {
		return result, err
	}
	unlock, err := storeLock(cfg, name, log)
	if err != nil {
		return result, err
	}
	defer unlock()
	store, err := newBrokerStore(cfg)
	if err != nil {
		return result, err
	}
	if o.Zen != nil {
		if err := mirrorZen(o, log); err != nil {
			return result, err
		}
	}
	source, sources := sourceFor(o, labels)
	paths, err := listOutput(o)
	if err != nil {
		return result, err
	}
	now := time.Now()
	id, err := newGenerationID(now)
	if err != nil {
		return result, err
	}
	gens := filepath.Join(store.outputDir(o.Name), "generations")
	if err := os.MkdirAll(gens, 0700); err != nil {
		return result, err
	}
	tmp := filepath.Join(gens, ".tmp-"+id)
	for _, sub := range []string{"pages", "private", "indexes"} {
		if err := os.MkdirAll(filepath.Join(tmp, sub), 0700); err != nil {
			return result, err
		}
	}
	committed := false
	defer func() {
		if !committed {
			os.RemoveAll(tmp)
		}
	}()
	root := o.Path
	if o.Storage == "snapshot" {
		root = filepath.Join(store.generationDir(o.Name, id), "snapshot")
	}
	var prev *previousSources
	if list, _ := store.generations(o.Name); len(list) > 0 {
		// The same branch's newest generation first: its files are the most
		// likely to be unchanged.
		sort.SliceStable(list, func(i, j int) bool { return branchOf(list[i]) == source.Branch && branchOf(list[j]) != source.Branch })
		for _, g := range list {
			// A retired generation still holds valid indexes of its unchanged
			// files: reuse needs the same object, size and last write.
			if g.Average == o.Average {
				if open, err := store.open(o.Name, g.ID); err == nil {
					defer open.Close()
					prev = &previousSources{gen: open}
				}
				break
			}
		}
	}
	pub := &publisher2{o: o, tmp: tmp, root: root, store: store}
	meta := BrokerGeneration{Protocol: brokerProtocol, ID: id, Output: o.Name, Created: now.UTC().Format(time.RFC3339),
		Average: o.Average, Storage: o.Storage, Labels: labels, Parts: map[string]BrokerPartStat{}, State: "ready", Source: source, Sources: sources, Kind: o.Kind}
	keys := make([]byte, 0, len(paths)*brokerKeyRecord)
	var bounds []string
	var pageEntries []BrokerEntry
	var pagePrivate []brokerPrivate
	flush := func() error {
		if len(pageEntries) == 0 {
			return nil
		}
		pageNo := len(bounds)
		bounds = append(bounds, pageEntries[0].Path)
		for i, e := range pageEntries {
			k, _ := hex.DecodeString(e.Key)
			var rec [8]byte
			binary.BigEndian.PutUint32(rec[:4], uint32(pageNo))
			binary.BigEndian.PutUint32(rec[4:], uint32(i))
			keys = append(append(keys, k...), rec[:]...)
		}
		if err := writeJSONFile(filepath.Join(tmp, "pages", pageName(pageNo)), brokerPage{Entries: pageEntries}); err != nil {
			return err
		}
		if err := writeJSONFile(filepath.Join(tmp, "private", pageName(pageNo)), brokerPrivatePage{Root: root, Entries: pagePrivate}); err != nil {
			return err
		}
		pageEntries, pagePrivate = nil, nil
		return nil
	}
	type job struct {
		path string
		prev previousFile
		ok   bool
	}
	for start := 0; start < len(paths); start += brokerPageEntries {
		end := start + brokerPageEntries
		if end > len(paths) {
			end = len(paths)
		}
		jobs := make([]job, 0, end-start)
		for _, path := range paths[start:end] {
			p, ok := prev.find(path)
			jobs = append(jobs, job{path: path, prev: p, ok: ok})
		}
		outcomes := make([]fileOutcome, len(jobs))
		var wg sync.WaitGroup
		var mu sync.Mutex
		var firstErr error
		next := make(chan int)
		for w := 0; w < cfg.Workers; w++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				for i := range next {
					out := pub.file(jobs[i].path, jobs[i].prev, jobs[i].ok)
					mu.Lock()
					if out.err != nil && firstErr == nil {
						firstErr = out.err
					}
					outcomes[i] = out
					mu.Unlock()
				}
			}()
		}
		for i := range jobs {
			mu.Lock()
			failed := firstErr != nil
			mu.Unlock()
			if failed {
				break
			}
			next <- i
		}
		close(next)
		wg.Wait()
		if firstErr != nil {
			return result, firstErr
		}
		for _, out := range outcomes {
			switch out.kind {
			case "skipped":
				result.Skipped++
				continue
			case "carried":
				result.Carried++
			case "reused":
				result.Reused++
			default:
				result.Indexed++
			}
			e := out.entry
			meta.Files++
			meta.Bytes += e.Size
			if e.Part != "" {
				s := meta.Parts[e.Part]
				s.Files++
				s.Bytes += e.Size
				meta.Parts[e.Part] = s
			}
			pageEntries = append(pageEntries, e)
			pagePrivate = append(pagePrivate, out.private)
			if len(pageEntries) == brokerPageEntries {
				if err := flush(); err != nil {
					return result, err
				}
			}
		}
	}
	if err := flush(); err != nil {
		return result, err
	}
	n := len(keys) / brokerKeyRecord
	order := make([]int, n)
	for i := range order {
		order[i] = i
	}
	sort.Slice(order, func(a, b int) bool {
		return string(keys[order[a]*brokerKeyRecord:order[a]*brokerKeyRecord+32]) < string(keys[order[b]*brokerKeyRecord:order[b]*brokerKeyRecord+32])
	})
	sorted := make([]byte, 0, len(keys))
	for _, i := range order {
		sorted = append(sorted, keys[i*brokerKeyRecord:(i+1)*brokerKeyRecord]...)
	}
	if err := os.WriteFile(filepath.Join(tmp, "keys.bin"), sorted, 0600); err != nil {
		return result, err
	}
	if bounds == nil {
		bounds = []string{}
	}
	meta.Pages = len(bounds)
	meta.Carried = result.Carried
	if err := writeJSONFile(filepath.Join(tmp, "bounds.json"), bounds); err != nil {
		return result, err
	}
	if err := writeJSONFile(filepath.Join(tmp, "generation.json"), meta); err != nil {
		return result, err
	}
	if err := os.Rename(tmp, store.generationDir(o.Name, id)); err != nil {
		return result, err
	}
	committed = true
	if prev != nil && prev.gen != nil {
		prev.gen.Close()
		prev.gen = nil
	}
	size := readStoreSize(cfg)
	size.Bytes += pub.stored
	size.Exact = size.Exact && pub.stored == 0
	_ = writeJSONFile(storeSizePath(cfg), size)
	result.Output, result.Generation, result.Files, result.Bytes = o.Name, id, meta.Files, meta.Bytes
	result.Branch, result.Commit, result.Dirty = source.Branch, source.Commit, source.Dirty
	result.StoredGB = gb(pub.stored)
	result.Pruned = pruneGenerations(store, o.Name, cfg.Retain)
	if result.Pruned > 0 || (cfg.StoreLimitGB > 0 && float64(size.Bytes) > cfg.StoreLimitGB*1e9) {
		dropped, total, err := cleanStore(cfg, store)
		if err != nil {
			return result, fmt.Errorf("published %s, but the store cleanup failed: %w", id, err)
		}
		result.Pruned += dropped
		result.StoreGB = gb(total)
	}
	return result, nil
}

type fileOutcome struct {
	kind    string // indexed, reused, carried, skipped
	entry   BrokerEntry
	private brokerPrivate
	err     error
}

type publisher2 struct {
	o       *BrokerOutput
	tmp     string
	root    string
	store   brokerStore
	mu      sync.Mutex
	stored  int64
	writing map[d.ChunkID]*chunkWrite
}

// chunkWrite is a chunk one worker is writing; the others wait for it.
type chunkWrite struct {
	done chan struct{}
	err  error
}

// keep puts a chunk into the chunk store unless it is there already. An
// output with repeated files or data meets the same chunk in several workers at
// once: one of them writes it and the others wait for that write.
func (p *publisher2) keep(id d.ChunkID, data []byte) error {
	if ok, _ := p.store.chunks.HasChunk(id); ok {
		return nil
	}
	p.mu.Lock()
	if w := p.writing[id]; w != nil {
		p.mu.Unlock()
		<-w.done
		return w.err
	}
	if p.writing == nil {
		p.writing = map[d.ChunkID]*chunkWrite{}
	}
	w := &chunkWrite{done: make(chan struct{})}
	p.writing[id] = w
	p.mu.Unlock()
	written, err := p.store.storeChunk(d.NewChunk(append([]byte(nil), data...)))
	w.err = err
	var n int64
	if written {
		n, _ = p.store.chunks.GetChunkSize(id)
	}
	p.mu.Lock()
	delete(p.writing, id) // the store answers for it from now on
	p.stored += n
	p.mu.Unlock()
	close(w.done)
	return w.err
}

// file publishes one file. A file that keeps changing (the producer is
// writing it) is retried; in a chunk store its previous version is carried,
// otherwise a new file is left for the next publication.
func (p *publisher2) file(path string, prev previousFile, hasPrev bool) fileOutcome {
	var last error
	for attempt := 0; attempt < 3; attempt++ {
		if attempt > 0 {
			time.Sleep(2 * time.Second)
		}
		out := p.fileOnce(path, prev, hasPrev)
		if errors.Is(out.err, errYoung) {
			last = out.err
			break // a young file is carried at once; no waiting
		}
		if out.err == nil || !errors.Is(out.err, errChanging) {
			return out
		}
		last = out.err
	}
	if p.o.Storage == "store" {
		if hasPrev && prev.stored && prev.entry.SHA256 != "" {
			idx := filepath.Join(p.tmp, "indexes", entryKey(path)+".caibx")
			if os.Link(prev.index, idx) == nil {
				return fileOutcome{kind: "carried", entry: prev.entry, private: prev.private}
			}
		}
		return fileOutcome{kind: "skipped"}
	}
	return fileOutcome{err: last}
}

var errChanging = errors.New("the file changed while it was published")
var errYoung = fmt.Errorf("%w (settling)", errChanging)

func (p *publisher2) fileOnce(path string, prev previousFile, hasPrev bool) fileOutcome {
	o := p.o
	key := entryKey(path)
	e := BrokerEntry{Path: path, Key: key, Part: o.partOf(path)}
	fail := func(err error) fileOutcome { return fileOutcome{err: err} }
	source := filepath.Join(o.Path, filepath.FromSlash(path))
	if o.Storage == "snapshot" {
		// The snapshot keeps this object even when the producer replaces the path.
		link := filepath.Join(p.tmp, "snapshot", filepath.FromSlash(path))
		if err := os.MkdirAll(filepath.Dir(link), 0700); err != nil {
			return fail(err)
		}
		os.Remove(link)
		if err := os.Link(source, link); err != nil {
			return fail(errors.New("snapshot needs the state folder on the output's volume"))
		}
		source = link
	}
	f, err := os.Open(source)
	if os.IsNotExist(err) {
		return fileOutcome{err: fmt.Errorf("%w: %q vanished", errChanging, path)}
	}
	if err != nil {
		return fail(err)
	}
	defer f.Close()
	identity, written, err := brokerIdentity(f)
	if err != nil {
		return fail(err)
	}
	info, err := f.Stat()
	if err != nil {
		return fail(err)
	}
	if o.Storage == "store" && o.SettleSeconds > 0 && time.Since(time.Unix(0, filetimeUnix(written))) < time.Duration(o.SettleSeconds)*time.Second {
		return fileOutcome{err: fmt.Errorf("%w: %q was written moments ago", errYoung, path)}
	}
	e.Size, e.Modified = info.Size(), written
	priv := brokerPrivate{Path: path, Identity: identity, Size: info.Size(), Written: written}
	indexPath := filepath.Join(p.tmp, "indexes", key+".caibx")
	os.Remove(indexPath)
	if hasPrev && prev.private.Identity == identity && prev.private.Size == priv.Size && prev.private.Written == written &&
		(o.Storage != "store" || prev.stored) {
		if os.Link(prev.index, indexPath) == nil {
			priv.SHA256, priv.Chunks = prev.private.SHA256, prev.private.Chunks
			e.SHA256, e.Chunks = prev.private.SHA256, prev.private.Chunks
			return fileOutcome{kind: "reused", entry: e, private: priv}
		}
	}
	var keep func(d.ChunkID, []byte) error
	if o.Storage == "store" {
		keep = p.keep
	}
	idx, sum, err := indexFile(f, info.Size(), o.Average, keep)
	if err != nil {
		return fail(err)
	}
	// A producer still writing would publish a torn state.
	if again, writtenAgain, err := brokerIdentity(f); err != nil || again != identity || writtenAgain != written {
		return fileOutcome{err: fmt.Errorf("%w: %q", errChanging, path)}
	}
	if after, err := os.Stat(source); err != nil || after.Size() != info.Size() {
		return fileOutcome{err: fmt.Errorf("%w: %q", errChanging, path)}
	}
	if err := saveIndex(indexPath, idx); err != nil {
		return fail(err)
	}
	priv.SHA256, priv.Chunks = sum, len(idx.Chunks)
	e.SHA256, e.Chunks = sum, len(idx.Chunks)
	return fileOutcome{kind: "indexed", entry: e, private: priv}
}

// pruneGenerations keeps the newest `retain` generations of each branch and
// removes the rest. A generation still open elsewhere is renamed aside and
// removed later.
func pruneGenerations(store brokerStore, output string, retain int) int {
	dir := filepath.Join(store.outputDir(output), "generations")
	entries, err := os.ReadDir(dir)
	if err != nil {
		return 0
	}
	for _, e := range entries {
		if strings.HasPrefix(e.Name(), ".trash-") {
			os.RemoveAll(filepath.Join(dir, e.Name()))
		}
	}
	list, err := store.generations(output) // newest first, every state
	if err != nil {
		return 0
	}
	kept := map[string]int{}
	pruned := 0
	for _, g := range list {
		branch := branchOf(g)
		if kept[branch] < retain {
			kept[branch]++
			continue
		}
		if dropGeneration(store, output, g.ID) {
			pruned++
		}
	}
	return pruned
}

func dropGeneration(store brokerStore, output, id string) bool {
	dir := filepath.Join(store.outputDir(output), "generations")
	trash := filepath.Join(dir, ".trash-"+id)
	if os.Rename(filepath.Join(dir, id), trash) != nil {
		return false
	}
	os.RemoveAll(trash)
	return true
}

// referencedChunks reads the indexes of every retained chunk-store generation.
func referencedChunks(cfg *BrokerConfig, store brokerStore) (map[d.ChunkID]struct{}, error) {
	refs := map[d.ChunkID]struct{}{}
	outputs, err := os.ReadDir(filepath.Join(cfg.State, "outputs"))
	if os.IsNotExist(err) {
		return refs, nil
	}
	if err != nil {
		return nil, err
	}
	for _, o := range outputs {
		list, err := store.generations(o.Name())
		if err != nil {
			return nil, err
		}
		for _, g := range list {
			if g.Storage != "store" {
				continue
			}
			indexes, err := os.ReadDir(filepath.Join(store.generationDir(o.Name(), g.ID), "indexes"))
			if err != nil {
				return nil, err
			}
			for _, entry := range indexes {
				idx, err := readIndex(filepath.Join(store.generationDir(o.Name(), g.ID), "indexes", entry.Name()))
				if err != nil {
					return nil, err
				}
				for _, c := range idx.Chunks {
					refs[c.ID] = struct{}{}
				}
			}
		}
	}
	return refs, nil
}

// cleanStore removes chunks no retained generation uses and, over the size
// limit, drops the oldest generations (keeping each output's newest) until
// the store fits. It runs under the publication lock.
func cleanStore(cfg *BrokerConfig, store brokerStore) (int, int64, error) {
	dropped := 0
	for {
		refs, err := referencedChunks(cfg, store)
		if err != nil {
			return dropped, 0, err
		}
		if err := store.chunks.Prune(context.Background(), refs); err != nil {
			return dropped, 0, err
		}
		var total int64
		filepath.WalkDir(cfg.Store, func(path string, e fs.DirEntry, err error) error {
			if err == nil && e.Type().IsRegular() {
				if info, err := e.Info(); err == nil {
					total += info.Size()
				}
			}
			return nil
		})
		_ = writeJSONFile(storeSizePath(cfg), storeSize{Bytes: total, Exact: true})
		if cfg.StoreLimitGB <= 0 || float64(total) <= cfg.StoreLimitGB*1e9 {
			return dropped, total, nil
		}
		// The oldest generation that is not its branch's newest.
		oldestOutput, oldestID := "", ""
		for _, o := range cfg.Outputs {
			list, _ := store.generations(o.Name)
			newest := map[string]bool{}
			for _, g := range list {
				if !newest[branchOf(g)] {
					newest[branchOf(g)] = true
					continue
				}
				if oldestID == "" || g.ID < oldestID {
					oldestOutput, oldestID = o.Name, g.ID
				}
			}
		}
		if oldestID == "" || !dropGeneration(store, oldestOutput, oldestID) {
			return dropped, total, nil // only the newest generations remain
		}
		dropped++
	}
}
