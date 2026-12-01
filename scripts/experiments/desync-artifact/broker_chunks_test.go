package main

import (
	"bytes"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"

	d "github.com/folbricht/desync"
)

func chunkTestStore(t *testing.T) brokerStore {
	t.Helper()
	root := t.TempDir()
	store, err := newBrokerStore(&BrokerConfig{Store: filepath.Join(root, "store"), State: filepath.Join(root, "state")})
	if err != nil {
		t.Fatal(err)
	}
	return store
}

func leftoverTemps(t *testing.T, store brokerStore) []string {
	t.Helper()
	var found []string
	_ = filepath.WalkDir(store.chunks.Base, func(path string, e os.DirEntry, err error) error {
		if err == nil && strings.HasPrefix(e.Name(), ".tmp-cacnk") {
			found = append(found, path)
		}
		return nil
	})
	return found
}

// A chunk already in place counts as stored even when Windows refuses to
// rename over it (a reader holds it open), and the temporary file goes away.
func TestStoreChunkKeepsTheCopyInPlace(t *testing.T) {
	store := chunkTestStore(t)
	data := bytes.Repeat([]byte("same data "), 5000)
	chunk := d.NewChunk(data)
	if written, err := store.storeChunk(chunk); err != nil || !written {
		t.Fatalf("first write: %v %v", written, err)
	}
	name := chunk.ID().String()
	path := filepath.Join(store.chunks.Base, name[:4], name) + store.converters.StorageExtension()
	reader, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	written, err := store.storeChunk(d.NewChunk(data))
	if err != nil {
		t.Fatalf("second write of the same chunk: %v", err)
	}
	if runtime.GOOS == "windows" && written {
		t.Fatal("Windows renamed over an open chunk; the test no longer covers the refusal")
	}
	if temps := leftoverTemps(t, store); len(temps) > 0 {
		t.Fatalf("temporary files left: %v", temps)
	}
	if got, err := store.chunks.GetChunk(chunk.ID()); err != nil || got == nil {
		t.Fatalf("chunk unreadable: %v", err)
	}
}

// Workers that meet the same chunk at once write it once and all succeed.
func TestPublisherKeepsOneChunkOnceAcrossWorkers(t *testing.T) {
	store := chunkTestStore(t)
	pub := &publisher2{store: store}
	data := bytes.Repeat([]byte("repeated file "), 20000)
	id := d.Digest.Sum(data)
	var wg sync.WaitGroup
	errs := make(chan error, 16)
	for i := 0; i < 16; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			errs <- pub.keep(id, data)
		}()
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		if err != nil {
			t.Fatal(err)
		}
	}
	size, err := store.chunks.GetChunkSize(id)
	if err != nil {
		t.Fatal(err)
	}
	if pub.stored != size {
		t.Fatalf("stored %d bytes, the chunk is %d", pub.stored, size)
	}
	if len(pub.writing) != 0 {
		t.Fatalf("writes left pending: %d", len(pub.writing))
	}
	if temps := leftoverTemps(t, store); len(temps) > 0 {
		t.Fatalf("temporary files left: %v", temps)
	}
}
