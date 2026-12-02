package main

import (
	"bytes"
	"crypto/sha256"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

// lockedLog collects a pull's log lines from its workers.
type lockedLog struct {
	mu  sync.Mutex
	buf bytes.Buffer
}

func (l *lockedLog) Write(b []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.buf.Write(b)
}

func (l *lockedLog) String() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.buf.String()
}

// A large rebuilt artifact that changed a little reaches a new destination
// as its changed chunks only, built from an earlier build in a seed_from
// folder: found by its relative path, or by its file name elsewhere. The
// seed is only read. The pull says up front what will travel and reports
// its progress while it runs.
func TestPullBuildsAMissingFileFromASeedFolder(t *testing.T) {
	every, announce := pullReportEvery, pullAnnounceBytes
	pullReportEvery, pullAnnounceBytes = 300*time.Millisecond, int64(MiB)
	t.Cleanup(func() { pullReportEvery, pullAnnounceBytes = every, announce })

	f := newBrokerFixture(t, "store")
	previous := randomBytes(t, 4*int(MiB))
	current := append([]byte{}, previous...)
	copy(current[2*int(MiB):], randomBytes(t, 64*1024)) // a small part was rebuilt
	writeFile(t, filepath.Join(f.source, "pkg", "build.bin"), current)
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	previousSum := sha256.Sum256(previous)

	for _, c := range []struct{ name, seedPath string }{
		{"the same relative path", filepath.Join("pkg", "build.bin")},
		{"the same file name elsewhere", filepath.Join("older", "drop", "build.bin")},
	} {
		t.Run(c.name, func(t *testing.T) {
			seeds := t.TempDir()
			writeFile(t, filepath.Join(seeds, c.seedPath), previous)
			dest := filepath.Join(t.TempDir(), "dest")
			cfg := f.pullConfig(dest)
			cfg.SeedFrom = []string{seeds}
			var log lockedLog
			got, err := pullOutput(cfg, &log)
			if err != nil {
				t.Fatalf("%v\n%s", err, log.String())
			}
			sameTree(t, f.source, dest, "")
			if got.Delta != 1 || got.ReceivedBytes >= int64(MiB) {
				t.Fatalf("delta %d, received %d bytes of %d: the seed was not used\n%s", got.Delta, got.ReceivedBytes, len(current), log.String())
			}
			seed, _ := os.ReadFile(filepath.Join(seeds, c.seedPath))
			if sha256.Sum256(seed) != previousSum {
				t.Fatal("the seed was changed")
			}
			for _, want := range []string{"reusing", "from seed", "pulling game generation"} {
				if !strings.Contains(log.String(), want) {
					t.Fatalf("the log lacks %q:\n%s", want, log.String())
				}
			}
		})
	}

	// Without a seed the log says up front that the file travels whole.
	dest := filepath.Join(t.TempDir(), "dest")
	var log lockedLog
	if _, err := pullOutput(f.pullConfig(dest), &log); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(log.String(), "no local copy to reuse; downloading") {
		t.Fatalf("a whole download was not announced:\n%s", log.String())
	}
}

// A client waiting for a generation learns whether a publication of the
// output is running, and since when.
func TestNoReadyGenerationSaysWhetherAPublicationRuns(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.start()
	dest := filepath.Join(t.TempDir(), "dest")
	if _, err := pullOutput(f.pullConfig(dest), nil); err == nil || !strings.Contains(err.Error(), "no publication of it is running") {
		t.Fatalf("idle broker: %v", err)
	}
	unlock, err := storeLock(f.cfg, "game", nil)
	if err != nil {
		t.Fatal(err)
	}
	_, err = pullOutput(f.pullConfig(dest), nil)
	unlock()
	if err == nil || !strings.Contains(err.Error(), "a publication of it has been running since 20") {
		t.Fatalf("during a publication: %v", err)
	}
	// The lock still excludes a second publication while it is held.
	unlock, err = storeLock(f.cfg, "game", nil)
	if err != nil {
		t.Fatal(err)
	}
	defer unlock()
	if now := publishingNow(f.cfg); now == nil || now.Output != "game" {
		t.Fatalf("publishing %+v", now)
	}
}

// The retry window counts failures in a row: an attempt that received data
// before it broke starts a new window, so a long transfer that breaks again
// and again while it advances is never given up; one that makes no progress
// is given up after the window.
func TestRetryWindowRestartsAfterProgress(t *testing.T) {
	retryFor, pause := pullRetryFor, pullPause
	pullRetryFor, pullPause = 300*time.Millisecond, 20*time.Millisecond
	t.Cleanup(func() { pullRetryFor, pullPause = retryFor, pause })
	p := &puller{}

	attempts := 0
	err := p.retry("advancing", func(moved *int64) error {
		attempts++
		if attempts == 8 {
			return nil
		}
		time.Sleep(100 * time.Millisecond)
		*moved = 1
		return errInterrupted
	})
	if err != nil {
		t.Fatalf("an advancing transfer was given up after %d attempts: %v", attempts, err)
	}

	start := time.Now()
	err = p.retry("stuck", func(*int64) error { return errInterrupted })
	if !errors.Is(err, errInterrupted) || time.Since(start) > 2*time.Second {
		t.Fatalf("a stuck transfer: %v after %s", err, time.Since(start))
	}
}

// A transfer whose rate falls far below the best rate this pull reached is
// broken off as an interruption, to be resumed on a new connection.
func TestMeterBreaksOffATrickle(t *testing.T) {
	window := pullSlowWindow
	pullSlowWindow = 100 * time.Millisecond
	t.Cleanup(func() { pullSlowWindow = window })
	p := &puller{}
	p.fastest.Store(100 * 1e6) // an earlier transfer reached 100 MB/s
	var moved int64
	m := p.meter(trickle{}, &moved)
	buf := make([]byte, 16)
	start := time.Now()
	for time.Since(start) < 5*time.Second {
		if _, err := m.Read(buf); err != nil {
			if !errors.Is(err, errSlow) || !transient(err) {
				t.Fatalf("error %v", err)
			}
			if moved == 0 || p.wire.Load() != moved {
				t.Fatalf("moved %d, wire %d", moved, p.wire.Load())
			}
			return
		}
	}
	t.Fatal("the trickle was not broken off")
}

// trickle yields one byte every 5 ms.
type trickle struct{}

func (trickle) Read(b []byte) (int, error) {
	time.Sleep(5 * time.Millisecond)
	b[0] = 1
	return 1, nil
}

var _ io.Reader = trickle{}
