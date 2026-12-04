package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// A publication says how much of the previous generation it reuses. One that
// rewrote a large file whole, as encryption with position-dependent keys
// does, is warned about and, under hold_reuse_below, held: clients keep
// getting the previous generation until an admin confirms it. A held
// generation never pushes out the ready one clients use.
func TestPublishReportsReuseAndHoldsAWholeRewrite(t *testing.T) {
	small := lowReuseBytes
	lowReuseBytes = int64(MiB)
	t.Cleanup(func() { lowReuseBytes = small })
	f := newBrokerFixture(t, "store")
	f.cfg.Retain = 1
	f.cfg.Outputs[0].HoldReuseBelow = 50
	pkg := filepath.Join(f.source, "pkg", "bundle.bin")
	content := randomBytes(t, 4*int(MiB))
	writeFile(t, pkg, content)
	var log lockedLog
	first, err := publishOutputLog(f.cfg, "game", nil, &log)
	if err != nil {
		t.Fatal(err)
	}
	if first.Parent != "" || first.NewBytes != int64(len(content)) || !strings.Contains(log.String(), "no earlier generation") {
		t.Fatalf("first publication %+v\n%s", first, log.String())
	}

	copy(content[MiB:], randomBytes(t, 32*1024)) // a small change
	writeFile(t, pkg, content)
	second, err := publishOutputLog(f.cfg, "game", nil, &log)
	if err != nil {
		t.Fatal(err)
	}
	if second.Parent != first.Generation || second.Held != "" || len(second.Warnings) != 0 ||
		second.NewBytes > 256*1024 || second.ReusedBytes < int64(len(content))-256*1024 {
		t.Fatalf("a small change: %+v", second)
	}
	if !strings.Contains(log.String(), "against generation "+first.Generation) {
		t.Fatalf("no reuse line:\n%s", log.String())
	}

	writeFile(t, pkg, randomBytes(t, len(content))) // rewritten whole
	third, err := publishOutputLog(f.cfg, "game", nil, &log)
	if err != nil {
		t.Fatal(err)
	}
	if third.Held == "" || len(third.Warnings) != 2 || !strings.Contains(third.Warnings[0], "encrypted or compressed as a whole") {
		t.Fatalf("a whole rewrite: %+v", third)
	}
	store := brokerStore{root: f.cfg.State}
	if g, err := store.generation("game", second.Generation); err != nil || g.State != "ready" {
		t.Fatalf("the ready generation was pruned or changed: %+v %v", g, err)
	}
	if g, _ := store.generation("game", third.Generation); g.State != "held" || g.NewBytes == nil || *g.NewBytes != third.NewBytes {
		t.Fatalf("held generation %+v", g)
	}

	f.start()
	dest := filepath.Join(t.TempDir(), "dest")
	var pullLog lockedLog
	got, err := pullOutput(f.pullConfig(dest), &pullLog)
	if err != nil || got.Generation != second.Generation || !strings.Contains(pullLog.String(), "is held until broker-confirm") {
		t.Fatalf("pull while held: %+v %v\n%s", got, err, pullLog.String())
	}
	pinned := f.pullConfig(dest)
	pinned.Generation = third.Generation
	if _, err := pullOutput(pinned, nil); err == nil || !strings.Contains(err.Error(), "held") {
		t.Fatalf("a pinned held generation: %v", err)
	}

	if err := brokerCommand([]string{"broker-confirm", f.configPath(), "game", third.Generation}); err != nil {
		t.Fatal(err)
	}
	if got, err = pullOutput(f.pullConfig(dest), nil); err != nil || got.Generation != third.Generation {
		t.Fatalf("pull after confirmation: %+v %v", got, err)
	}
	if err := brokerCommand([]string{"broker-confirm", f.configPath(), "game", third.Generation}); err == nil {
		t.Fatal("a ready generation was confirmed again")
	}
}

// A set pull takes code and data from generations with the same label value,
// never the newest code with older data; after_pull then runs once in the
// destination, again only when something changed or it failed before. A
// pull's status stays readable after it ends.
func TestSetPullsMatchingGenerationsAndRunsAfterPull(t *testing.T) {
	f := newBrokerFixture(t, "store")
	data := filepath.Join(f.root, "data")
	f.cfg.Outputs = append(f.cfg.Outputs, BrokerOutput{Name: "data", Path: data, Average: 16 * 1024, Storage: "store", SettleSeconds: -1})
	publish := func(output, build string) string {
		t.Helper()
		r, err := publishOutput(f.cfg, output, map[string]string{"build": build})
		if err != nil {
			t.Fatal(err)
		}
		return r.Generation
	}
	writeFile(t, filepath.Join(f.source, "code.bin"), []byte("code 1"))
	writeFile(t, filepath.Join(data, "data.bin"), []byte("data 1"))
	code1, data1 := publish("game", "1"), publish("data", "1")
	writeFile(t, filepath.Join(f.source, "code.bin"), []byte("code 2"))
	publish("game", "2") // its data is not published yet
	f.start()

	root := t.TempDir()
	cfg := f.pullConfig(filepath.Join(root, "code"))
	cfg.Set = &BrokerPullSet{Label: "build", Outputs: []BrokerPullMember{{Output: "data", Destination: filepath.Join(root, "data")}}}
	cfg.AfterPull = []string{"cmd", "/c", "echo", "%HGS_PULL_GENERATION%>assembled.txt"}
	got, err := pullOutput(cfg, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got.Generation != code1 || len(got.Set) != 1 || got.Set[0].Generation != data1 || !strings.HasPrefix(got.AfterPull, "ran in") {
		t.Fatalf("set pull %+v", got)
	}
	// The newer build=2 exists in one output only: the pull says so.
	if !strings.Contains(got.SetNote, "the newest set build=2 is incomplete (game ready, data missing); pulling build=1") {
		t.Fatalf("no note on the incomplete newer set: %q", got.SetNote)
	}
	strict := *cfg
	strict.Set = &BrokerPullSet{Label: "build", Outputs: cfg.Set.Outputs, RequireNewest: true}
	if _, err := pullOutput(&strict, nil); err == nil || !strings.Contains(err.Error(), "require_newest") {
		t.Fatalf("require_newest pulled an older set: %v", err)
	}
	if b, _ := os.ReadFile(filepath.Join(root, "code", "assembled.txt")); strings.TrimSpace(string(b)) != code1 {
		t.Fatalf("after_pull wrote %q", b)
	}
	if b, _ := os.ReadFile(filepath.Join(root, "data", "data.bin")); string(b) != "data 1" {
		t.Fatalf("data %q", b)
	}
	if got, err = pullOutput(cfg, nil); err != nil || !strings.HasPrefix(got.AfterPull, "skipped") {
		t.Fatalf("an unchanged pull: %+v %v", got, err)
	}
	if s, err := readPullStatus(cfg); err != nil || s.State != "done" || s.FilesDone != s.Files || s.Generation != code1 {
		t.Fatalf("status %+v %v", s, err)
	}

	// A set may also list all its outputs, the configuration naming none.
	all := *cfg
	all.Output, all.Destination = "", ""
	all.Set = &BrokerPullSet{Label: "build", Outputs: []BrokerPullMember{{Output: "game", Destination: filepath.Join(root, "code")}, cfg.Set.Outputs[0]}}
	if got, err := pullOutput(&all, nil); err != nil || got.Output != "game" || got.Generation != code1 || got.Set[0].Generation != data1 {
		t.Fatalf("a set listing every output: %+v %v", got, err)
	}
	twice := *cfg
	twice.Set = &BrokerPullSet{Label: "build", Outputs: []BrokerPullMember{{Output: "game", Destination: filepath.Join(root, "other")}}}
	if _, err := pullOutput(&twice, nil); err == nil || !strings.Contains(err.Error(), "named twice") {
		t.Fatalf("an output named twice: %v", err)
	}

	// A held build=2 of data: the set stays at build=1, and confirming it
	// says the set is complete.
	f.cfg.Outputs[1].HoldNewGB = 1e-9
	writeFile(t, filepath.Join(data, "data.bin"), []byte("data 2"))
	data2 := publish("data", "2")
	f.cfg.Outputs[1].HoldNewGB = 0
	store := brokerStore{root: f.cfg.State}
	if g, _ := store.generation("data", data2); g.State != "held" {
		t.Fatalf("data 2 is %s", g.State)
	}
	if got, err = pullOutput(cfg, nil); err != nil || got.Set[0].Generation != data1 || !strings.Contains(got.SetNote, "data held until broker-confirm") {
		t.Fatalf("a held member: %+v %v", got, err)
	}
	code2, _ := store.generations("game")
	if lines := labelPeers(store, f.cfg, "game", code2[0]); len(lines) != 1 || lines[0] != "build=2: game ready, data held (incomplete: set pulls keep the previous complete set)" {
		t.Fatalf("set lines before the confirmation %q", lines)
	}
	if err := brokerCommand([]string{"broker-confirm", f.configPath(), "data", data2}); err != nil {
		t.Fatal(err)
	}
	if lines := labelPeers(store, f.cfg, "game", code2[0]); len(lines) != 1 || !strings.HasSuffix(lines[0], "data ready (complete)") {
		t.Fatalf("set lines after the confirmation %q", lines)
	}
	failing := *cfg
	failing.AfterPull = []string{"cmd", "/c", "exit", "3"}
	if _, err := pullOutput(&failing, nil); err == nil || !strings.Contains(err.Error(), "after_pull failed") {
		t.Fatalf("a failing after_pull: %v", err)
	}
	// The failure is remembered: the next pull runs after_pull although
	// nothing changed since.
	got, err = pullOutput(cfg, nil)
	if err != nil || got.Set[0].Generation != data2 || !strings.HasPrefix(got.AfterPull, "ran in") {
		t.Fatalf("after a failure: %+v %v", got, err)
	}

	missing := *cfg
	missing.Set = &BrokerPullSet{Label: "nightly", Outputs: cfg.Set.Outputs}
	if _, err := pullOutput(&missing, nil); err == nil || !strings.Contains(err.Error(), "carries the label nightly") {
		t.Fatalf("an unknown label: %v", err)
	}
	overlap := *cfg
	overlap.Set = &BrokerPullSet{Label: "build", Outputs: []BrokerPullMember{{Output: "data", Destination: filepath.Join(root, "code", "data")}}}
	if _, err := pullOutput(&overlap, nil); err == nil || !strings.Contains(err.Error(), "overlap") {
		t.Fatalf("overlapping destinations: %v", err)
	}
}

// A configuration value of the wrong JSON type is named in JSON terms.
func TestPullConfigNamesAWrongJSONType(t *testing.T) {
	path := filepath.Join(t.TempDir(), "pull.json")
	writeFile(t, path, []byte(`{"set": {"label": "build", "outputs": [{"output": "a", "destination": "C:/a", "seed_from": "C:/old"}]}}`))
	if _, err := loadPullConfig(path); err == nil || !strings.Contains(err.Error(), `"set.outputs.0.seed_from" must be a list of strings`) {
		t.Fatalf("%v", err)
	}
}
