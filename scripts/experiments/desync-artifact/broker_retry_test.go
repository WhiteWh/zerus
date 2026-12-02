package main

import (
	"bytes"
	"fmt"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

// A broker restart in the middle of a pull is waited out: whole files,
// bundles of small files and requests that could not connect while the
// broker was down are repeated, and the pull completes. A broken bundle asks
// again only for the files it did not install.
func TestPullWaitsOutABrokerRestart(t *testing.T) {
	retryFor, pause := pullRetryFor, pullPause
	pullRetryFor, pullPause = 20*time.Second, 100*time.Millisecond
	t.Cleanup(func() { pullRetryFor, pullPause = retryFor, pause })

	for _, c := range []struct {
		name         string
		big, small   int
		smallSize    int
		wantRepeated string
	}{
		{"whole files", 12, 40, 64 * 1024, "retrying in"},
		{"a bundle of small files", 0, 100, 256 * 1024, "bundle: "},
	} {
		t.Run(c.name, func(t *testing.T) {
			f := newBrokerFixture(t, "store")
			for i := 0; i < c.big; i++ {
				writeFile(t, filepath.Join(f.source, "big", fmt.Sprintf("%02d.bin", i)), randomBytes(t, 2*int(MiB)))
			}
			for i := 0; i < c.small; i++ {
				writeFile(t, filepath.Join(f.source, "small", fmt.Sprintf("%03d.bin", i)), randomBytes(t, c.smallSize))
			}
			if _, err := publishOutput(f.cfg, "game", nil); err != nil {
				t.Fatal(err)
			}
			f.start()

			dest := filepath.Join(t.TempDir(), "dest")
			restarted := make(chan struct{})
			var once sync.Once
			var log bytes.Buffer
			var logMu sync.Mutex
			got, err := pullOutputWith(f.pullConfig(dest), writerFunc(func(b []byte) (int, error) {
				logMu.Lock()
				defer logMu.Unlock()
				return log.Write(b)
			}), PullHooks{Progress: func(done, total int, received int64, g BrokerGeneration) {
				if done < 1 {
					return
				}
				// The first finished file takes the broker down; the pull
				// goes on while it is down and after it is back.
				once.Do(func() {
					down := make(chan struct{})
					go func() {
						f.restart(500*time.Millisecond, func() { close(down) })
						close(restarted)
					}()
					<-down
				})
			}})
			<-restarted
			if err != nil {
				t.Fatalf("pull failed across a broker restart: %v\n%s", err, log.String())
			}
			if want := c.big + c.small; got.Files != want {
				t.Fatalf("pulled %d files, want %d", got.Files, want)
			}
			sameTree(t, f.source, dest, "")
			if !strings.Contains(log.String(), c.wantRepeated) {
				t.Fatalf("expected %q among the repeated requests:\n%s", c.wantRepeated, log.String())
			}
			if c.big == 0 && strings.Contains(log.String(), fmt.Sprintf("bundle: %d files left", c.small)) {
				t.Fatalf("the repeated bundle asked again for files it had installed:\n%s", log.String())
			}
		})
	}
}

type writerFunc func([]byte) (int, error)

func (w writerFunc) Write(b []byte) (int, error) { return w(b) }
