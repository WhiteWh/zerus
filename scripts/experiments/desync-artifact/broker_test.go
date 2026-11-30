package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type brokerFixture struct {
	t        *testing.T
	root     string
	source   string
	cfg      *BrokerConfig
	endpoint string
	broker   string
	client   string // client identity folder
	clientFP string
	stop     context.CancelFunc
	done     chan error
}

func makeIdentity(t *testing.T, dir string) (string, string) {
	t.Helper()
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	init := filepath.Join(dir, "identity-init.json")
	if err := os.WriteFile(init, []byte("{}"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := initializeIdentity(init); err != nil {
		t.Fatal(err)
	}
	_, fp, err := loadIdentity(filepath.Join(dir, "identity"))
	if err != nil {
		t.Fatal(err)
	}
	return filepath.Join(dir, "identity"), fp
}

func writeFile(t *testing.T, path string, data []byte) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, data, 0600); err != nil {
		t.Fatal(err)
	}
}

func randomBytes(t *testing.T, n int) []byte {
	b := make([]byte, n)
	if _, err := rand.Read(b); err != nil {
		t.Fatal(err)
	}
	return b
}

func newBrokerFixture(t *testing.T, snapshot bool) *brokerFixture {
	root := t.TempDir()
	f := &brokerFixture{t: t, root: root, source: filepath.Join(root, "out")}
	brokerIdentity, brokerFP := makeIdentity(t, filepath.Join(root, "broker"))
	f.client, f.clientFP = makeIdentity(t, filepath.Join(root, "client"))
	f.broker = brokerFP
	f.cfg = &BrokerConfig{State: filepath.Join(root, "state"), Identity: brokerIdentity, Listen: []string{"127.0.0.1:7450"},
		Outputs: []BrokerOutput{{Name: "game", Path: f.source, Average: 16 * 1024, Snapshot: snapshot,
			Parts: []BrokerPart{{Name: "first", Prefixes: []string{"maps/first"}}}, Exclude: []string{"scratch"}}}}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Listen = []string{"127.0.0.1:0"}
	if err := os.MkdirAll(f.cfg.State, 0700); err != nil {
		t.Fatal(err)
	}
	if _, err := accessCommand(f.cfg, []string{"add", "tester", f.clientFP}); err != nil {
		t.Fatal(err)
	}
	return f
}

func (f *brokerFixture) start() {
	ctx, cancel := context.WithCancel(context.Background())
	f.stop = cancel
	f.done = make(chan error, 1)
	ready := make(chan string, 1)
	go func() {
		f.done <- serveBrokerUntil(ctx, f.cfg, func(addresses []string) { ready <- addresses[0] })
	}()
	select {
	case f.endpoint = <-ready:
	case err := <-f.done:
		f.t.Fatal(err)
	case <-time.After(10 * time.Second):
		f.t.Fatal("broker did not start")
	}
	f.t.Cleanup(func() { cancel(); <-f.done })
}

func (f *brokerFixture) pullConfig(dest string) *BrokerPullConfig {
	return &BrokerPullConfig{Identity: f.client, Endpoint: f.endpoint, Broker: f.broker, Output: "game",
		Destination: dest, State: dest + "-state", StashBytes: 16 * MiB}
}

func sameTree(t *testing.T, want, got string, skip string) {
	t.Helper()
	filepath.Walk(want, func(path string, info os.FileInfo, err error) error {
		if err != nil || info.IsDir() {
			return err
		}
		rel, _ := filepath.Rel(want, path)
		if skip != "" && strings.HasPrefix(filepath.ToSlash(rel), skip) {
			return nil
		}
		a, _ := os.ReadFile(path)
		b, err := os.ReadFile(filepath.Join(got, rel))
		if err != nil || !bytes.Equal(a, b) {
			t.Fatalf("%s differs after pull", rel)
		}
		return nil
	})
}

func TestBrokerAnswersSameDeltaAndFullAgainstTheClientsFiles(t *testing.T) {
	f := newBrokerFixture(t, false)
	big := randomBytes(t, 3*int(MiB))
	writeFile(t, filepath.Join(f.source, "paks", "content.ucas"), big)
	writeFile(t, filepath.Join(f.source, "maps", "first", "a.umap"), []byte("first map"))
	writeFile(t, filepath.Join(f.source, "maps", "second", "b.umap"), []byte("second map"))
	writeFile(t, filepath.Join(f.source, "config.ini"), []byte("[x]\ny=1\n"))
	writeFile(t, filepath.Join(f.source, "scratch", "tmp.bin"), []byte("never published"))
	pub, err := publishOutput(f.cfg, "game", map[string]string{"commit": "abc123"})
	if err != nil {
		t.Fatal(err)
	}
	if pub.Files != 4 || pub.Indexed != 4 {
		t.Fatalf("publication %+v", pub)
	}
	f.start()

	dest := filepath.Join(f.root, "dest")
	// The client already has an older big file (a changed middle and an
	// insertion), one identical small file, one different small file and one
	// file the generation does not contain.
	old := append([]byte{}, big[:MiB]...)
	old = append(old, randomBytes(t, 4096)...)
	old = append(old, big[MiB:]...)
	copy(old[2*MiB:], randomBytes(t, 8192))
	writeFile(t, filepath.Join(dest, "paks", "content.ucas"), old)
	writeFile(t, filepath.Join(dest, "maps", "first", "a.umap"), []byte("first map"))
	writeFile(t, filepath.Join(dest, "config.ini"), []byte("[x]\ny=0\n"))
	writeFile(t, filepath.Join(dest, "stale.txt"), []byte("left from before"))
	cfg := f.pullConfig(dest)
	cfg.RemoveExtra = true
	got, err := pullOutput(cfg, io.Discard)
	if err != nil {
		t.Fatal(err)
	}
	if got.Same != 1 || got.Delta != 1 || got.Full != 2 || got.Removed != 1 || got.Files != 4 {
		t.Fatalf("pull %+v", got)
	}
	if got.ReceivedBytes > int64(len(big))/4 {
		t.Fatalf("delta received %d bytes of a %d byte file", got.ReceivedBytes, len(big))
	}
	sameTree(t, f.source, dest, "scratch")
	if _, err := os.Stat(filepath.Join(dest, "stale.txt")); !os.IsNotExist(err) {
		t.Fatal("an extra file stayed")
	}
	again, err := pullOutput(cfg, io.Discard)
	if err != nil {
		t.Fatal(err)
	}
	if again.Same != 4 || again.ReceivedBytes != 0 {
		t.Fatalf("second pull %+v", again)
	}

	// A part alone.
	partDest := filepath.Join(f.root, "part")
	partCfg := f.pullConfig(partDest)
	partCfg.Parts = []string{"first"}
	part, err := pullOutput(partCfg, io.Discard)
	if err != nil || part.Files != 1 {
		t.Fatalf("part pull %+v %v", part, err)
	}

	// An unrelated local file travels whole even though it is large.
	unrelated := filepath.Join(f.root, "unrelated")
	writeFile(t, filepath.Join(unrelated, "paks", "content.ucas"), randomBytes(t, len(big)))
	u, err := pullOutput(f.pullConfig(unrelated), io.Discard)
	if err != nil || u.Full != 4 || u.Delta != 0 {
		t.Fatalf("unrelated pull %+v %v", u, err)
	}
	sameTree(t, f.source, unrelated, "scratch")
}

func TestBrokerRetiresAGenerationWhoseSourceChangedInPlace(t *testing.T) {
	f := newBrokerFixture(t, false)
	data := randomBytes(t, 2*int(MiB))
	path := filepath.Join(f.source, "content.ucas")
	writeFile(t, path, data)
	writeFile(t, filepath.Join(f.source, "small.txt"), []byte("small"))
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	// The producer rewrites the bytes in place, keeping size and object.
	h, err := os.OpenFile(path, os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	h.WriteAt(randomBytes(t, 4096), 1000)
	h.Close()
	_, err = pullOutput(f.pullConfig(filepath.Join(f.root, "dest")), io.Discard)
	if err == nil || !strings.Contains(err.Error(), "no longer available") {
		t.Fatalf("expected a retired generation, got %v", err)
	}
	list, _ := brokerStore{f.cfg.State}.generations("game")
	if len(list) != 1 || list[0].State != "stale" {
		t.Fatalf("generation not marked stale: %+v", list)
	}
	// Publishing again serves the new bytes and reuses the unchanged index.
	pub, err := publishOutput(f.cfg, "game", nil)
	if err != nil || pub.Reused != 1 || pub.Indexed != 1 {
		t.Fatalf("republish %+v %v", pub, err)
	}
	dest := filepath.Join(f.root, "dest2")
	if _, err := pullOutput(f.pullConfig(dest), io.Discard); err != nil {
		t.Fatal(err)
	}
	sameTree(t, f.source, dest, "")
}

func TestBrokerSnapshotKeepsServingAReplacedFile(t *testing.T) {
	f := newBrokerFixture(t, true)
	first := randomBytes(t, int(MiB)+5)
	path := filepath.Join(f.source, "content.ucas")
	writeFile(t, path, first)
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	// The producer replaces the file (a new object at the same path).
	next := path + ".new"
	writeFile(t, next, randomBytes(t, int(MiB)))
	if err := os.Rename(next, path); err != nil {
		t.Fatal(err)
	}
	dest := filepath.Join(f.root, "dest")
	if _, err := pullOutput(f.pullConfig(dest), io.Discard); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(filepath.Join(dest, "content.ucas"))
	if !bytes.Equal(got, first) {
		t.Fatal("snapshot generation served other bytes")
	}
}

func TestBrokerAdmitsOnlyListedClientsAndRevocationTakesEffect(t *testing.T) {
	f := newBrokerFixture(t, false)
	writeFile(t, filepath.Join(f.source, "a.txt"), []byte("a"))
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	stranger, strangerFP := makeIdentity(t, filepath.Join(f.root, "stranger"))
	cfg := f.pullConfig(filepath.Join(f.root, "dest"))
	cfg.Identity = stranger
	if _, err := pullOutput(cfg, io.Discard); err == nil {
		t.Fatal("an unlisted client was served")
	}
	if _, err := accessCommand(f.cfg, []string{"add", "second", strangerFP}); err != nil {
		t.Fatal(err)
	}
	if _, err := pullOutput(cfg, io.Discard); err != nil {
		t.Fatalf("an added client was refused: %v", err)
	}
	if _, err := accessCommand(f.cfg, []string{"revoke", "second"}); err != nil {
		t.Fatal(err)
	}
	if _, err := pullOutput(cfg, io.Discard); err == nil {
		t.Fatal("a revoked client was served")
	}
	// A wrong broker fingerprint is refused by the client.
	wrong := f.pullConfig(filepath.Join(f.root, "dest3"))
	wrong.Broker = strings.Repeat("0", 64)
	if _, err := pullOutput(wrong, io.Discard); err == nil {
		t.Fatal("the client accepted another broker")
	}
}

func TestBrokerPlanAndStatus(t *testing.T) {
	f := newBrokerFixture(t, false)
	writeFile(t, filepath.Join(f.source, "a.txt"), []byte("alpha"))
	writeFile(t, filepath.Join(f.source, "big.bin"), randomBytes(t, int(MiB)+1))
	pub, err := publishOutput(f.cfg, "game", nil)
	if err != nil {
		t.Fatal(err)
	}
	f.start()
	client, err := newBrokerClient(f.pullConfig(filepath.Join(f.root, "x")))
	if err != nil {
		t.Fatal(err)
	}
	var status struct {
		Outputs []struct {
			Name        string             `json:"name"`
			Generations []BrokerGeneration `json:"generations"`
		} `json:"outputs"`
	}
	if err := client.getJSON("/broker/v1/status", &status); err != nil {
		t.Fatal(err)
	}
	if len(status.Outputs) != 1 || len(status.Outputs[0].Generations) != 1 || status.Outputs[0].Generations[0].ID != pub.Generation {
		t.Fatalf("status %+v", status)
	}
	alpha := sumBytes([]byte("alpha"))
	body, _ := json.Marshal(map[string]any{"files": []BrokerLocal{
		{Path: "a.txt", Size: 5, SHA256: alpha}, {Path: "big.bin", Size: 10}, {Path: "gone.txt", Size: 1}, {Path: "big.bin", Size: 0}}})
	resp, err := client.do(http.MethodPost, "/broker/v1/generations/game/"+pub.Generation+"/plan", bytes.NewReader(body), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	var plan struct {
		Files []BrokerAnswer `json:"files"`
	}
	json.NewDecoder(resp.Body).Decode(&plan)
	want := []string{"same", "delta", "absent", "full"}
	for i, a := range plan.Files {
		if a.Answer != want[i] {
			t.Fatalf("plan answer %d = %s, want %s", i, a.Answer, want[i])
		}
	}
}

func TestOverlayAddresses(t *testing.T) {
	for _, ok := range []string{"10.42.0.200:7450", "192.168.1.5:1", "100.101.102.103:7450", "[fd7a:115c:a1e0::1]:7450", "127.0.0.1:9"} {
		if err := overlayAddress(ok, false); err != nil {
			t.Fatalf("%s refused: %v", ok, err)
		}
	}
	for _, bad := range []string{"8.8.8.8:443", "0.0.0.0:7450", "example.invalid:7450", "10.0.0.1", "[2001:db8::1]:7450", "100.128.0.1:7450", "10.0.0.1:0"} {
		if err := overlayAddress(bad, false); err == nil {
			t.Fatalf("%s admitted", bad)
		}
	}
}

func TestBrokerJobsAreRegisteredAndBounded(t *testing.T) {
	f := newBrokerFixture(t, false)
	old := os.Stdout
	r, w, _ := os.Pipe()
	os.Stdout = w
	err := jobCommand(f.cfg, []string{"start", "cook", "part=first", "stage=cook"})
	w.Close()
	os.Stdout = old
	out, _ := io.ReadAll(r)
	if err != nil {
		t.Fatal(err)
	}
	id := strings.TrimSpace(string(out))
	if err := jobCommand(f.cfg, []string{"update", id, "progress=40"}); err != nil {
		t.Fatal(err)
	}
	if err := jobCommand(f.cfg, []string{"finish", id, "succeeded"}); err != nil {
		t.Fatal(err)
	}
	jobs := readJobs(f.cfg, 10)
	if len(jobs) != 1 || jobs[0].State != "succeeded" || jobs[0].Fields["progress"] != "40" || jobs[0].Fields["part"] != "first" {
		t.Fatalf("jobs %+v", jobs)
	}
	if jobCommand(f.cfg, []string{"update", id, "bad key=1"}) == nil {
		t.Fatal("an invalid field was accepted")
	}
}

func TestBrokerAccessPolicyGrantsReadsByProject(t *testing.T) {
	f := newSharedFixture(t)
	state := t.TempDir()
	cfg := &BrokerConfig{State: state, Access: &BrokerAccess{Policy: f.policyPath, Operator: syntheticOperator},
		Outputs: []BrokerOutput{{Name: "shared", Path: state, Project: "proj-shared"}, {Name: "private", Path: state, Project: "proj-alice"}}}
	if err := cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	gate := &admission{cfg: cfg, host: f.host, trust: acceptTrust{}, now: time.Now}
	request := func(device string) *http.Request {
		r := &http.Request{TLS: &tls.ConnectionState{PeerCertificates: []*x509.Certificate{f.devices[device].cert}}}
		return r
	}
	shared, private := &cfg.Outputs[0], &cfg.Outputs[1]
	for _, c := range []struct {
		device          string
		connect, sh, pr bool
	}{
		{"alice-laptop", true, true, true},
		{"bob-laptop", true, true, false},
		{"carol-console", true, false, false},
		{"stranger", false, false, false},
	} {
		if got := gate.verify(*request(c.device).TLS) == nil; got != c.connect {
			t.Fatalf("%s connect = %v", c.device, got)
		}
		if gate.readable(request(c.device), shared) != c.sh || gate.readable(request(c.device), private) != c.pr {
			t.Fatalf("%s read rights wrong", c.device)
		}
	}
	// A new revision revoking a device applies to the next request.
	f.revision++
	f.revokedDevices = []string{f.devices["bob-laptop"].fingerprint}
	f.writePolicy()
	if gate.readable(request("bob-laptop"), shared) || gate.verify(*request("bob-laptop").TLS) == nil {
		t.Fatal("a revoked device still reads")
	}
	// Rolling the policy back is refused, also by a restarted broker.
	f.revision--
	f.revokedDevices = nil
	f.writePolicy()
	restarted := &admission{cfg: cfg, host: f.host, trust: acceptTrust{}, now: time.Now}
	if gate.readable(request("alice-laptop"), shared) || restarted.readable(request("alice-laptop"), shared) {
		t.Fatal("a rolled-back policy was accepted")
	}
	// Outputs must name a project once a policy is used.
	bad := &BrokerConfig{State: state, Access: cfg.Access, Outputs: []BrokerOutput{{Name: "x", Path: state}}}
	if bad.normalize() == nil {
		t.Fatal("an output without a project was accepted under a policy")
	}
}

func TestUnrealLogsBecomeJobProgress(t *testing.T) {
	var p ueProgress
	for _, line := range []string{
		"[2026.11.30-10.00.00:000][  0]LogInit: Display: Running engine",
		"********** COOK COMMAND STARTED **********",
		"LogCook: Display: Cooked packages 120 Packages Remain 380 Total 500",
		"LogCook: Display: Cooked packages 400 Packages Remain 100 Total 500",
		"Shaders: Error: synthetic failure",
	} {
		p.feed(line)
	}
	f := p.fields()
	if f["stage"] != "cook" || f["progress"] != "80" || f["total"] != "500" || f["log_errors"] != "1" {
		t.Fatalf("fields %v", f)
	}
	p.feed("********** COOK COMMAND COMPLETED **********")
	p.feed("AutomationTool exiting with ExitCode=0 (Success)")
	if p.Success == nil || !*p.Success || p.fields()["exit_code"] != "0" || p.Stage != "cook done" {
		t.Fatalf("end %+v", p)
	}
	var c ueProgress
	c.feed("LogInit: Display: Failure - 3 error(s), 1 warning(s)")
	if c.Success == nil || *c.Success {
		t.Fatal("a commandlet failure was not seen")
	}
	text := "line one\r\nline two\r\n"
	var u16 []byte
	for _, r := range text {
		u16 = append(u16, byte(r), 0)
	}
	if logText(u16, true) != text {
		t.Fatal("UTF-16LE logs are not decoded")
	}
}

func TestUnrealFollowFinishesTheJobAndPublishes(t *testing.T) {
	f := newBrokerFixture(t, false)
	f.cfg.Modules = map[string]json.RawMessage{"ue": json.RawMessage("{}")}
	writeFile(t, filepath.Join(f.source, "a.pak"), []byte("cooked"))
	log := filepath.Join(f.root, "cook.log")
	writeFile(t, log, []byte("********** COOK COMMAND STARTED **********\nLogCook: Display: Cooked packages 1 Packages Remain 1 Total 2\n"))
	old := os.Stdout
	r, w, _ := os.Pipe()
	os.Stdout = w
	err := jobCommand(f.cfg, []string{"start", "cook"})
	w.Close()
	os.Stdout = old
	out, _ := io.ReadAll(r)
	if err != nil {
		t.Fatal(err)
	}
	id := strings.TrimSpace(string(out))
	go func() {
		time.Sleep(3 * time.Second)
		fh, _ := os.OpenFile(log, os.O_APPEND|os.O_WRONLY, 0)
		fh.WriteString("LogCook: Display: Cooked packages 2 Packages Remain 0 Total 2\nAutomationTool exiting with ExitCode=0 (Success)\n")
		fh.Close()
	}()
	state, err := followLog(f.cfg, id, log, time.Minute, nil)
	if err != nil || state != "succeeded" {
		t.Fatalf("follow %s %v", state, err)
	}
	jobs := readJobs(f.cfg, 1)
	if jobs[0].State != "succeeded" || jobs[0].Fields["progress"] != "100" {
		t.Fatalf("job %+v", jobs[0])
	}
	projects, err := detectUnreal(f.root)
	if err != nil || len(projects) != 0 {
		t.Fatalf("detect %v %v", projects, err)
	}
	game := filepath.Join(f.root, "proj", "Sample")
	writeFile(t, filepath.Join(game, "Sample.uproject"), []byte(`{"EngineAssociation":"0.0"}`))
	writeFile(t, filepath.Join(game, "Config", "DefaultGame.ini"), []byte("[/Script/UnrealEd.ProjectPackagingSettings]\nbUseIoStore=True\nbUseZenStore=False\n"))
	writeFile(t, filepath.Join(game, "Saved", "StagedBuilds", "TargetA", "x.utoc"), []byte("x"))
	writeFile(t, filepath.Join(game, "Saved", "Cooked", "TargetB", "y.uasset"), []byte("y"))
	projects, err = detectUnreal(f.root)
	if err != nil || len(projects) != 1 || len(projects[0].Outputs) != 2 || projects[0].Settings["bUseZenStore"] != "False" ||
		projects[0].Outputs[0].Name != "sample-targeta-staged" || projects[0].Outputs[1].Name != "sample-targetb-cooked" {
		t.Fatalf("detect %+v %v", projects, err)
	}
}
