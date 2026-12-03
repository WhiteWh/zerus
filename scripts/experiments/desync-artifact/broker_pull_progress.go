// Broker pull: what a pull reports while it runs (what will travel, how fast
// it goes), the detection of a connection that slowed to a crawl, and seed
// files from other local folders.
package main

import (
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

// pullReportEvery paces the progress line a pull logs while it runs.
var pullReportEvery = 30 * time.Second

// pullAnnounceBytes: a file at least this large gets a line saying what will
// travel for it (its delta, or why it is downloaded whole) before it does.
var pullAnnounceBytes = int64(64 * MiB)

// A transfer whose rate over pullSlowWindow falls below a pullSlowFactor-th
// of the best rate this pull reached is broken off and resumed on a new
// connection: a connection between sites can degrade to a trickle that never
// stops completely, so no idle limit catches it.
var pullSlowWindow, pullSlowFactor = 2 * time.Minute, int64(20)

var errSlow = fmt.Errorf("the connection slowed to a crawl: %w", errInterrupted)

// utcNow stamps log lines in UTC, so lines from computers whose clocks are
// set to different time zones can be compared directly.
func utcNow() string { return time.Now().UTC().Format("2006-01-02T15:04:05Z") }

// human is a size for a log line: MB below a gigabyte, GB above.
func human(n int64) string {
	if n < 1e9 {
		return fmt.Sprintf("%.1f MB", float64(n)/1e6)
	}
	return gb(n)
}

// announce logs what will travel for a large file.
func (p *puller) announce(e BrokerEntry, format string, args ...any) {
	if e.Size >= pullAnnounceBytes {
		p.note(fmt.Sprintf(format, args...))
	}
}

// note logs a line about a transfer, stamped in UTC, and hands it to the
// page.
func (p *puller) note(line string) {
	p.progress("%s %s", utcNow(), line)
	if p.hooks.Note != nil {
		p.hooks.Note(line)
	}
}

// meter counts the bytes of a response as they arrive and ends a transfer
// that slowed to a crawl.
type meter struct {
	r       io.Reader
	p       *puller
	moved   *int64
	started time.Time
	bytes   int64
}

// meter wraps a response body.
func (p *puller) meter(r io.Reader, moved *int64) io.Reader {
	return &meter{r: r, p: p, moved: moved, started: time.Now()}
}

func (m *meter) Read(b []byte) (int, error) {
	n, err := m.r.Read(b)
	if n > 0 {
		m.p.wire.Add(int64(n))
		*m.moved += int64(n)
		m.bytes += int64(n)
	}
	if elapsed := time.Since(m.started); err == nil && elapsed >= pullSlowWindow {
		rate := int64(float64(m.bytes) / elapsed.Seconds())
		fastest := m.p.fastest.Load()
		if fastest > 0 && rate < fastest/pullSlowFactor {
			return n, errSlow
		}
		for rate > fastest && !m.p.fastest.CompareAndSwap(fastest, rate) {
			fastest = m.p.fastest.Load()
		}
		m.started, m.bytes = time.Now(), 0
	}
	return n, err
}

// reportProgress logs a progress line every pullReportEvery and updates the
// page's progress, until stop is closed.
func (p *puller) reportProgress(stop <-chan struct{}) {
	tick := time.NewTicker(pullReportEvery)
	defer tick.Stop()
	last, at := p.wire.Load(), time.Now()
	for {
		select {
		case <-stop:
			return
		case now := <-tick.C:
			wire := p.wire.Load()
			rate := float64(wire-last) / now.Sub(at).Seconds()
			last, at = wire, now
			s := p.status(rate)
			fetch := ""
			if s.ExpectedBytes > 0 {
				fetch = fmt.Sprintf(" of %s to fetch for the files under way", human(s.ExpectedBytes))
			}
			left := ""
			if s.Left != "" {
				left = ", about " + s.Left + " left for them"
			}
			p.progress("%s progress: %d of %d files (%s of %s), %s received%s (%.1f MB/s now%s), %s reused from local files",
				utcNow(), s.FilesDone, s.Files, human(s.DoneBytes), human(s.Bytes), human(wire), fetch, rate/1e6, left, human(s.ReusedBytes))
			p.writeStatusOf(s)
			p.report()
		}
	}
}

// pullStatus is what a pull writes to its state folder while it runs, for
// broker-pull PULLCONFIG status: a large file's size on disk lags far behind
// what was written into it.
type pullStatus struct {
	Output        string `json:"output"`
	Generation    string `json:"generation"`
	State         string `json:"state"` // running, done, failed
	Error         string `json:"error,omitempty"`
	PID           int    `json:"pid"`
	Started       string `json:"started"`
	Updated       string `json:"updated"`
	Files         int    `json:"files"`
	FilesDone     int    `json:"files_done"`
	Bytes         int64  `json:"bytes"`
	DoneBytes     int64  `json:"done_bytes"`
	ReceivedBytes int64  `json:"received_bytes"`
	ExpectedBytes int64  `json:"expected_bytes"`
	ReusedBytes   int64  `json:"reused_bytes"`
	Rate          string `json:"rate,omitempty"`
	Left          string `json:"left,omitempty"`
}

func pullStatusPath(cfg *BrokerPullConfig) string {
	return filepath.Join(cfg.State, "pull-"+cfg.Output+".status.json")
}

// status sums up the pull; rate is the current rate in bytes a second.
func (p *puller) status(rate float64) pullStatus {
	p.mu.Lock()
	s := pullStatus{Output: p.cfg.Output, Generation: p.gen.ID, State: "running", PID: os.Getpid(),
		Started: p.started.UTC().Format(time.RFC3339), Updated: utcNow(), Files: p.total, FilesDone: p.done,
		DoneBytes: p.doneBytes, ReusedBytes: p.result.ReusedBytes}
	p.mu.Unlock()
	s.Bytes = p.gen.Bytes
	if len(p.cfg.Parts) > 0 {
		s.Bytes = 0
		for _, part := range p.cfg.Parts {
			s.Bytes += p.gen.Parts[part].Bytes
		}
	}
	s.ReceivedBytes, s.ExpectedBytes = p.wire.Load(), p.expected.Load()
	if rate > 0 {
		s.Rate = fmt.Sprintf("%.1f MB/s", rate/1e6)
		if s.ExpectedBytes > s.ReceivedBytes {
			s.Left = (time.Duration(float64(s.ExpectedBytes-s.ReceivedBytes)/rate) * time.Second).Round(time.Minute).String()
		}
	}
	return s
}

// writeStatus records the pull's state; ended with the pull's outcome.
func (p *puller) writeStatus(err error, ended bool) {
	s := p.status(0)
	if ended {
		s.State = "done"
		if err != nil {
			s.State, s.Error = "failed", err.Error()
		}
	}
	p.writeStatusOf(s)
}

func (p *puller) writeStatusOf(s pullStatus) { _ = writeJSONFile(pullStatusPath(p.cfg), s) }

// readPullStatus reads a pull's status; a running pull whose process is gone
// says so.
func readPullStatus(cfg *BrokerPullConfig) (pullStatus, error) {
	var s pullStatus
	if err := readJSONFile(pullStatusPath(cfg), MiB, &s); err != nil {
		return s, fmt.Errorf("no pull of %s has recorded its state in %s yet", cfg.Output, cfg.State)
	}
	if s.State == "running" && !processAlive(s.PID) {
		s.State = "stopped"
		s.Error = "the pulling process ended without finishing"
	}
	return s, nil
}

// seedFinder looks for a local file to build a missing file from: the same
// relative path, or else the same file name, in the seed_from folders.
type seedFinder struct {
	once  sync.Once
	names map[string][]string // lower-case file name -> paths
}

func (p *puller) seedFor(e BrokerEntry) string {
	if len(p.cfg.SeedFrom) == 0 || e.Size < brokerSmallFile {
		return ""
	}
	for _, folder := range p.cfg.SeedFrom {
		path := filepath.Join(folder, filepath.FromSlash(e.Path))
		if info, err := os.Stat(path); err == nil && info.Mode().IsRegular() && info.Size() > 0 {
			return path
		}
	}
	p.seeds.once.Do(func() {
		p.seeds.names = map[string][]string{}
		for _, folder := range p.cfg.SeedFrom {
			_ = filepath.WalkDir(folder, func(path string, d fs.DirEntry, err error) error {
				if err != nil {
					return nil
				}
				if d.Type().IsRegular() && !strings.HasSuffix(d.Name(), ".hgs-pull") {
					if info, err := d.Info(); err == nil && info.Size() >= brokerSmallFile {
						name := strings.ToLower(d.Name())
						p.seeds.names[name] = append(p.seeds.names[name], path)
					}
				}
				return nil
			})
		}
	})
	// Of several files with the name, the closest in size.
	best, gap := "", int64(-1)
	for _, path := range p.seeds.names[strings.ToLower(filepath.Base(filepath.FromSlash(e.Path)))] {
		info, err := os.Stat(path)
		if err != nil {
			continue
		}
		g := info.Size() - e.Size
		if g < 0 {
			g = -g
		}
		if gap < 0 || g < gap {
			best, gap = path, g
		}
	}
	return best
}
