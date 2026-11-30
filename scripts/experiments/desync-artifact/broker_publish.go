// Broker publication: index an output folder into a new immutable generation.
package main

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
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
)

type BrokerPublished struct {
	Output     string `json:"output"`
	Generation string `json:"generation"`
	Files      int    `json:"files"`
	Bytes      int64  `json:"bytes"`
	Indexed    int    `json:"indexed"`
	Reused     int    `json:"reused"`
	Pruned     int    `json:"pruned"`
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
		if o.excluded(rel) {
			if e.IsDir() {
				return filepath.SkipDir
			}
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

// indexFile chunks a file with the broker's parameters and hashes it whole.
func indexFile(f *os.File, size int64, average uint64) (d.Index, string, error) {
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
		idx.Chunks = append(idx.Chunks, d.IndexChunk{ID: d.Digest.Sum(data), Start: offset, Size: uint64(len(data))})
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

// previousSources walks the newest ready generation's private pages in path
// order, so a new publication reuses indexes of unchanged files.
type previousSources struct {
	gen   *brokerGen
	page  int
	pos   int
	cur   *brokerPrivatePage
	ready bool
}

func (p *previousSources) find(path string) (brokerPrivate, string, bool) {
	if p == nil || p.gen == nil {
		return brokerPrivate{}, "", false
	}
	for {
		if p.cur == nil || p.pos >= len(p.cur.Entries) {
			if p.ready {
				p.page++
			}
			p.ready = true
			if p.page >= p.gen.meta.Pages {
				return brokerPrivate{}, "", false
			}
			_, q, err := p.gen.page(p.page)
			if err != nil {
				return brokerPrivate{}, "", false
			}
			p.cur, p.pos = q, 0
			continue
		}
		e := p.cur.Entries[p.pos]
		if e.Path < path {
			p.pos++
			continue
		}
		if e.Path == path {
			p.pos++
			return e, filepath.Join(p.gen.dir, "indexes", entryKey(path)+".caibx"), true
		}
		return brokerPrivate{}, "", false
	}
}

func publishOutput(cfg *BrokerConfig, name string, labels map[string]string) (BrokerPublished, error) {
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
	store := brokerStore{cfg.State}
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
	if o.Snapshot {
		root = filepath.Join(store.generationDir(o.Name, id), "snapshot")
	}
	var prev *previousSources
	if list, _ := store.generations(o.Name); len(list) > 0 {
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
	meta := BrokerGeneration{Protocol: brokerProtocol, ID: id, Output: o.Name, Created: now.UTC().Format(time.RFC3339),
		Files: len(paths), Average: o.Average, Snapshot: o.Snapshot, Labels: labels, Parts: map[string]BrokerPartStat{}, State: "ready"}
	keys := make([]byte, 0, len(paths)*brokerKeyRecord)
	var bounds []string
	type job struct {
		pos  int
		path string
		prev brokerPrivate
		idx  string
		ok   bool
	}
	for start := 0; start < len(paths); start += brokerPageEntries {
		end := start + brokerPageEntries
		if end > len(paths) {
			end = len(paths)
		}
		pageNo := len(bounds)
		bounds = append(bounds, paths[start])
		entries := make([]BrokerEntry, end-start)
		privs := make([]brokerPrivate, end-start)
		jobs := make([]job, 0, end-start)
		for i, path := range paths[start:end] {
			p, idx, ok := prev.find(path)
			jobs = append(jobs, job{pos: i, path: path, prev: p, idx: idx, ok: ok})
		}
		var wg sync.WaitGroup
		var mu sync.Mutex
		var firstErr error
		next := make(chan job)
		for w := 0; w < cfg.Workers; w++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				for j := range next {
					e, p, reused, err := publishFile(o, tmp, root, j.path, j.prev, j.idx, j.ok)
					mu.Lock()
					if err != nil && firstErr == nil {
						firstErr = err
					}
					entries[j.pos], privs[j.pos] = e, p
					if err == nil {
						if reused {
							result.Reused++
						} else {
							result.Indexed++
						}
					}
					mu.Unlock()
				}
			}()
		}
		for _, j := range jobs {
			mu.Lock()
			failed := firstErr != nil
			mu.Unlock()
			if failed {
				break
			}
			next <- j
		}
		close(next)
		wg.Wait()
		if firstErr != nil {
			return result, firstErr
		}
		for i, e := range entries {
			meta.Bytes += e.Size
			if e.Part != "" {
				s := meta.Parts[e.Part]
				s.Files++
				s.Bytes += e.Size
				meta.Parts[e.Part] = s
			}
			k, _ := hex.DecodeString(e.Key)
			var rec [8]byte
			binary.BigEndian.PutUint32(rec[:4], uint32(pageNo))
			binary.BigEndian.PutUint32(rec[4:], uint32(i))
			keys = append(append(keys, k...), rec[:]...)
		}
		if err := writeJSONFile(filepath.Join(tmp, "pages", pageName(pageNo)), brokerPage{Entries: entries}); err != nil {
			return result, err
		}
		if err := writeJSONFile(filepath.Join(tmp, "private", pageName(pageNo)), brokerPrivatePage{Root: root, Entries: privs}); err != nil {
			return result, err
		}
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
	result.Output, result.Generation, result.Files, result.Bytes = o.Name, id, meta.Files, meta.Bytes
	result.Pruned = pruneGenerations(store, o.Name, cfg.Retain)
	return result, nil
}

// publishFile indexes one file (or reuses the previous generation's index of
// the same unchanged object) into the new generation folder.
func publishFile(o *BrokerOutput, tmp, root, path string, prev brokerPrivate, prevIndex string, hasPrev bool) (BrokerEntry, brokerPrivate, bool, error) {
	key := entryKey(path)
	e := BrokerEntry{Path: path, Key: key, Part: o.partOf(path)}
	source := filepath.Join(o.Path, filepath.FromSlash(path))
	if o.Snapshot {
		// The snapshot keeps this object even when the producer replaces the path.
		link := filepath.Join(tmp, "snapshot", filepath.FromSlash(path))
		if err := os.MkdirAll(filepath.Dir(link), 0700); err != nil {
			return e, brokerPrivate{}, false, err
		}
		if err := os.Link(source, link); err != nil {
			return e, brokerPrivate{}, false, errors.New("snapshot needs the state folder on the output's volume")
		}
		source = link
	}
	f, err := os.Open(source)
	if err != nil {
		return e, brokerPrivate{}, false, err
	}
	defer f.Close()
	identity, written, err := brokerIdentity(f)
	if err != nil {
		return e, brokerPrivate{}, false, err
	}
	info, err := f.Stat()
	if err != nil {
		return e, brokerPrivate{}, false, err
	}
	e.Size, e.Modified = info.Size(), written
	p := brokerPrivate{Path: path, Identity: identity, Size: info.Size(), Written: written}
	indexPath := filepath.Join(tmp, "indexes", key+".caibx")
	if hasPrev && prev.Identity == identity && prev.Size == p.Size && prev.Written == written {
		if os.Link(prevIndex, indexPath) == nil {
			p.SHA256, p.Chunks = prev.SHA256, prev.Chunks
			e.SHA256, e.Chunks = prev.SHA256, prev.Chunks
			return e, p, true, nil
		}
	}
	idx, sum, err := indexFile(f, info.Size(), o.Average)
	if err != nil {
		return e, p, false, err
	}
	// A producer still writing would publish a torn state.
	if again, writtenAgain, err := brokerIdentity(f); err != nil || again != identity || writtenAgain != written {
		return e, p, false, fmt.Errorf("output changed while publishing: %q", path)
	}
	if after, err := f.Stat(); err != nil || after.Size() != info.Size() {
		return e, p, false, fmt.Errorf("output changed while publishing: %q", path)
	}
	if err := saveIndex(indexPath, idx); err != nil {
		return e, p, false, err
	}
	p.SHA256, p.Chunks = sum, len(idx.Chunks)
	e.SHA256, e.Chunks = sum, len(idx.Chunks)
	return e, p, false, nil
}

// pruneGenerations keeps the newest generations and removes the rest. A
// generation still open elsewhere is renamed aside and removed later.
func pruneGenerations(store brokerStore, output string, retain int) int {
	dir := filepath.Join(store.outputDir(output), "generations")
	entries, err := os.ReadDir(dir)
	if err != nil {
		return 0
	}
	var ids []string
	for _, e := range entries {
		name := e.Name()
		if strings.HasPrefix(name, ".trash-") {
			os.RemoveAll(filepath.Join(dir, name))
			continue
		}
		if validGenerationID(name) {
			ids = append(ids, name)
		}
	}
	sort.Sort(sort.Reverse(sort.StringSlice(ids)))
	pruned := 0
	for i, id := range ids {
		if i < retain {
			continue
		}
		trash := filepath.Join(dir, ".trash-"+id)
		if os.Rename(filepath.Join(dir, id), trash) == nil {
			pruned++
			os.RemoveAll(trash)
		}
	}
	return pruned
}
