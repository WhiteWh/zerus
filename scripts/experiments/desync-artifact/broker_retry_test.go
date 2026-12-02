package main

import (
	"bytes"
	"fmt"
	"io"
	"net"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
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

// A connection that stops carrying data without breaking (a link between
// sites that died silently) is given up after brokerIdle, and the pull
// resumes the file on a new connection instead of waiting forever.
func TestPullGivesUpAStalledConnection(t *testing.T) {
	idle, pause := brokerIdle, pullPause
	brokerIdle, pullPause = 500*time.Millisecond, 50*time.Millisecond
	t.Cleanup(func() { brokerIdle, pullPause = idle, pause })

	f := newBrokerFixture(t, "store")
	content := randomBytes(t, 4*int(MiB))
	writeFile(t, filepath.Join(f.source, "game.pkg"), content)
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	proxy := stallingProxy(t, strings.TrimPrefix(f.endpoint, "https://"), 2*int64(MiB))

	dest := filepath.Join(t.TempDir(), "dest")
	cfg := f.pullConfig(dest)
	cfg.Endpoint = "https://" + proxy
	var log bytes.Buffer
	var logMu sync.Mutex
	done := make(chan error, 1)
	var got BrokerPulled
	go func() {
		var err error
		got, err = pullOutput(cfg, writerFunc(func(b []byte) (int, error) {
			logMu.Lock()
			defer logMu.Unlock()
			return log.Write(b)
		}))
		done <- err
	}()
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("pull failed: %v\n%s", err, log.String())
		}
	case <-time.After(60 * time.Second):
		t.Fatal("the pull waited on the stalled connection")
	}
	sameTree(t, f.source, dest, "")
	if !strings.Contains(log.String(), "sent nothing for too long") {
		t.Fatalf("the stall was not reported as one:\n%s", log.String())
	}
	if got.ReceivedBytes >= 2*int64(len(content)) {
		t.Fatalf("received %d bytes for a %d-byte file: the resumed pull started over", got.ReceivedBytes, len(content))
	}
}

// stallingProxy forwards connections to target. The first connection to
// carry more than after bytes towards the client stops forwarding there and
// stays open, as a dead link does; later connections pass normally.
func stallingProxy(t *testing.T, target string, after int64) string {
	l, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	var stalled atomic.Bool
	var mu sync.Mutex
	var conns []net.Conn
	keep := func(c ...net.Conn) {
		mu.Lock()
		defer mu.Unlock()
		conns = append(conns, c...)
	}
	t.Cleanup(func() {
		l.Close()
		mu.Lock()
		defer mu.Unlock()
		for _, c := range conns {
			c.Close()
		}
	})
	go func() {
		for {
			client, err := l.Accept()
			if err != nil {
				return
			}
			server, err := net.Dial("tcp4", target)
			if err != nil {
				client.Close()
				continue
			}
			keep(client, server)
			go func() { io.Copy(server, client); server.Close() }()
			go func() {
				buf := make([]byte, 32*1024)
				var sent int64
				for {
					n, err := server.Read(buf)
					if n > 0 {
						if sent+int64(n) > after && stalled.CompareAndSwap(false, true) {
							return // stop forwarding, keep both ends open
						}
						if _, werr := client.Write(buf[:n]); werr != nil {
							return
						}
						sent += int64(n)
					}
					if err != nil {
						client.Close()
						return
					}
				}
			}()
		}
	}()
	return l.Addr().String()
}
