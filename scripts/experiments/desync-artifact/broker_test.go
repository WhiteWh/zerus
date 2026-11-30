package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	d "github.com/folbricht/desync"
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

func newBrokerFixture(t *testing.T, storage string) *brokerFixture {
	root := t.TempDir()
	f := &brokerFixture{t: t, root: root, source: filepath.Join(root, "out")}
	brokerIdentity, brokerFP := makeIdentity(t, filepath.Join(root, "broker"))
	f.client, f.clientFP = makeIdentity(t, filepath.Join(root, "client"))
	f.broker = brokerFP
	f.cfg = &BrokerConfig{State: filepath.Join(root, "state"), Identity: brokerIdentity, Listen: []string{"127.0.0.1:7450"},
		Outputs: []BrokerOutput{{Name: "game", Path: f.source, Average: 16 * 1024, Storage: storage,
			Parts: []BrokerPart{{Name: "first", Prefixes: []string{"maps/first"}}}, Exclude: []string{"scratch"}}}}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Outputs[0].SettleSeconds = -1 // tests publish right after writing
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
		Destination: dest, State: dest + "-state", StashBytes: 16 * MiB, Parallel: 4}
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
	f := newBrokerFixture(t, "store")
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
	f := newBrokerFixture(t, "live")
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
	list, _ := brokerStore{root: f.cfg.State}.generations("game")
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
	f := newBrokerFixture(t, "snapshot")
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
	f := newBrokerFixture(t, "store")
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
	f := newBrokerFixture(t, "store")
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
	for _, ok := range []string{"10.0.0.7:7450", "192.168.1.5:1", "100.101.102.103:7450", "[fd7a:115c:a1e0::1]:7450", "127.0.0.1:9"} {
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
	f := newBrokerFixture(t, "store")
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
	f := newBrokerFixture(t, "store")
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
		projects[0].Outputs[0].Name != "sample-targeta-build" || projects[0].Outputs[0].Kind != "build" ||
		projects[0].Outputs[1].Name != "sample-targetb-cooked" || projects[0].Outputs[1].Kind != "cooked" {
		t.Fatalf("detect %+v %v", projects, err)
	}
}

func countChunks(t *testing.T, dir string) int {
	n := 0
	filepath.Walk(dir, func(path string, info os.FileInfo, err error) error {
		if err == nil && !info.IsDir() {
			n++
		}
		return nil
	})
	return n
}

func TestBrokerStoreKeepsGenerationsWhileTheNextBuildRewritesTheFolder(t *testing.T) {
	f := newBrokerFixture(t, "store")
	first := randomBytes(t, 2*int(MiB))
	path := filepath.Join(f.source, "content.ucas")
	writeFile(t, path, first)
	writeFile(t, filepath.Join(f.source, "maps", "first", "a.umap"), []byte("map v1"))
	pub, err := publishOutput(f.cfg, "game", nil)
	if err != nil {
		t.Fatal(err)
	}
	f.start()
	// The next build rewrites in place, removes and adds files.
	h, _ := os.OpenFile(path, os.O_WRONLY, 0)
	h.WriteAt(randomBytes(t, 100000), 500000)
	h.Close()
	os.Remove(filepath.Join(f.source, "maps", "first", "a.umap"))
	writeFile(t, filepath.Join(f.source, "new.bin"), []byte("new"))
	dest := filepath.Join(f.root, "dest")
	cfg := f.pullConfig(dest)
	cfg.Generation = pub.Generation
	if _, err := pullOutput(cfg, io.Discard); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(filepath.Join(dest, "content.ucas"))
	m, _ := os.ReadFile(filepath.Join(dest, "maps", "first", "a.umap"))
	if !bytes.Equal(got, first) || string(m) != "map v1" {
		t.Fatal("the stored generation did not survive the next build")
	}
	// The next generation stores only the new chunks and serves the new state.
	second, err := publishOutput(f.cfg, "game", nil)
	if err != nil || second.Files != 2 || second.Indexed != 2 {
		t.Fatalf("second %+v %v", second, err)
	}
	dest2 := filepath.Join(f.root, "dest2")
	if _, err := pullOutput(f.pullConfig(dest2), io.Discard); err != nil {
		t.Fatal(err)
	}
	sameTree(t, f.source, dest2, "scratch")
}

func TestBrokerCarriesAFileTheBuildIsStillWriting(t *testing.T) {
	f := newBrokerFixture(t, "store")
	path := filepath.Join(f.source, "busy.uasset")
	writeFile(t, path, []byte("version one"))
	writeFile(t, filepath.Join(f.source, "calm.uasset"), []byte("calm"))
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(f.source, "fresh.uasset"), []byte("fresh"))
	old := time.Now().Add(-time.Minute)
	os.Chtimes(filepath.Join(f.source, "fresh.uasset"), old, old)
	os.Chtimes(filepath.Join(f.source, "calm.uasset"), old, old)
	f.cfg.Outputs[0].SettleSeconds = 10
	stop := make(chan struct{})
	done := make(chan struct{})
	go func() {
		defer close(done)
		for i := 0; ; i++ {
			select {
			case <-stop:
				return
			default:
			}
			os.WriteFile(path, []byte(fmt.Sprintf("being written %d %s", i, strings.Repeat("x", i%5000))), 0600)
			time.Sleep(5 * time.Millisecond)
		}
	}()
	pub, err := publishOutput(f.cfg, "game", nil)
	close(stop)
	<-done
	if err != nil || pub.Carried != 1 || pub.Files != 3 {
		t.Fatalf("publish while writing %+v %v", pub, err)
	}
	f.start()
	dest := filepath.Join(f.root, "dest")
	if _, err := pullOutput(f.pullConfig(dest), io.Discard); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "busy.uasset")); string(b) != "version one" {
		t.Fatalf("carried file = %q", b)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "fresh.uasset")); string(b) != "fresh" {
		t.Fatal("a new file was not published")
	}
}

func TestBrokerStoreDropsUnusedChunksAndKeepsItsLimit(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Retain = 1
	path := filepath.Join(f.source, "a.bin")
	writeFile(t, path, randomBytes(t, 512*1024))
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	firstCount := countChunks(t, f.cfg.Store)
	writeFile(t, path, randomBytes(t, 512*1024))
	pub, err := publishOutput(f.cfg, "game", nil)
	if err != nil || pub.Pruned != 1 {
		t.Fatalf("second %+v %v", pub, err)
	}
	store, _ := newBrokerStore(f.cfg)
	refs, err := referencedChunks(f.cfg, store)
	if err != nil {
		t.Fatal(err)
	}
	if got := countChunks(t, f.cfg.Store); got != len(refs) || firstCount == 0 {
		t.Fatalf("store holds %d chunks after cleanup; the kept generation uses %d", got, len(refs))
	}
	// Over the limit, older generations go; the newest stays.
	f.cfg.Retain = 10
	f.cfg.StoreLimitGB = 0.0001
	for i := 0; i < 3; i++ {
		writeFile(t, path, randomBytes(t, 512*1024))
		if _, err := publishOutput(f.cfg, "game", nil); err != nil {
			t.Fatal(err)
		}
	}
	list, _ := brokerStore{root: f.cfg.State}.generations("game")
	if len(list) != 1 {
		t.Fatalf("%d generations kept over the limit", len(list))
	}
}

func TestUnrealZenOutputIsMirroredBeforeEachPublication(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Modules = map[string]json.RawMessage{"ue": json.RawMessage("{}")}
	// A stand-in for zen.exe: "oplog mirror PROJECT OPLOG TARGET --decompress".
	fake := filepath.Join(f.root, "zen.bat")
	writeFile(t, fake, []byte("@echo off\r\nmkdir \"%5\\Game\\Content\" 2>nul\r\necho cooked %3 %4> \"%5\\Game\\Content\\a.uasset\"\r\n"))
	mirror := filepath.Join(f.root, "zen-mirror")
	f.cfg.Outputs[0].Path = mirror
	f.cfg.Outputs[0].Zen = &BrokerZen{Exe: fake, Project: "proj", Oplog: "targeta"}
	f.cfg.Listen = []string{"127.0.0.1:7450"}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Outputs[0].SettleSeconds = -1
	pub, err := publishOutput(f.cfg, "game", nil)
	if err != nil || pub.Files != 1 {
		t.Fatalf("zen publish %+v %v", pub, err)
	}
	writeFile(t, filepath.Join(mirror, "stale.txt"), []byte("left behind"))
	pub, err = publishOutput(f.cfg, "game", nil)
	if err != nil || pub.Files != 1 {
		t.Fatalf("a stale file survived the mirror: %+v %v", pub, err)
	}
	// A folder the broker did not make is never emptied.
	other := filepath.Join(f.root, "precious")
	writeFile(t, filepath.Join(other, "keep.txt"), []byte("mine"))
	f.cfg.Outputs[0].Path = other
	if _, err := publishOutput(f.cfg, "game", nil); err == nil {
		t.Fatal("a foreign folder was used as the zen mirror")
	}
	if _, err := os.Stat(filepath.Join(other, "keep.txt")); err != nil {
		t.Fatal("a foreign file was removed")
	}
}

func TestBrokerDropRemovesAnOutputAndItsChunks(t *testing.T) {
	f := newBrokerFixture(t, "store")
	writeFile(t, filepath.Join(f.source, "a.bin"), randomBytes(t, 256*1024))
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	if countChunks(t, f.cfg.Store) == 0 {
		t.Fatal("nothing stored")
	}
	old := os.Stdout
	_, w, _ := os.Pipe()
	os.Stdout = w
	d.Digest = d.SHA512256{} // a fresh process has no SHA-256 setting yet
	err := brokerCommand([]string{"broker-drop", f.configPath(), "game"})
	w.Close()
	os.Stdout = old
	if err != nil {
		t.Fatal(err)
	}
	if n := countChunks(t, f.cfg.Store); n != 0 {
		t.Fatalf("%d chunks left after dropping the only output", n)
	}
	if list, _ := (brokerStore{root: f.cfg.State}).generations("game"); len(list) != 0 {
		t.Fatal("generations left")
	}
}

// configPath writes the fixture's configuration for command-line tests.
func (f *brokerFixture) configPath() string {
	cfg := *f.cfg
	cfg.Listen = []string{"127.0.0.1:7450"}
	b, _ := json.Marshal(cfg)
	path := filepath.Join(f.root, "broker.json")
	writeFile(f.t, path, b)
	return path
}

// haveGit: the hermetic build environment has no git; tests then name the
// branch with labels, which exercises the same retention and selection.
func haveGit() bool {
	_, err := exec.LookPath("git")
	return err == nil
}

func git(t *testing.T, dir string, args ...string) {
	t.Helper()
	if !haveGit() {
		return
	}
	cmd := exec.Command("git", append([]string{"-C", dir, "-c", "user.name=t", "-c", "user.email=t@example.invalid"}, args...)...)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %v: %v %s", args, err, out)
	}
}

func TestBrokerKeepsGenerationsPerBranchAndPullsTheAskedBranch(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Retain = 2
	// The output lives inside the project checkout, as an engine's Saved folder does.
	if err := os.MkdirAll(f.source, 0700); err != nil {
		t.Fatal(err)
	}
	git(t, f.source, "init", "-q", "-b", "main")
	writeFile(t, filepath.Join(f.source, ".gitignore"), []byte("Saved/\n"))
	git(t, f.source, "add", ".gitignore")
	git(t, f.source, "commit", "-q", "-m", "start")
	f.cfg.Outputs[0].Path = filepath.Join(f.source, "Saved", "Cooked")
	cooked := f.cfg.Outputs[0].Path
	branch := "main"
	publish := func(content string) BrokerPublished {
		writeFile(t, filepath.Join(cooked, "a.uasset"), []byte(content))
		var labels map[string]string
		if !haveGit() {
			labels = map[string]string{"branch": branch}
		}
		pub, err := publishOutput(f.cfg, "game", labels)
		if err != nil {
			t.Fatal(err)
		}
		return pub
	}
	m1 := publish("main 1")
	if m1.Branch != "main" || (haveGit() && len(m1.Commit) != 40) || m1.Dirty {
		t.Fatalf("main publication %+v", m1)
	}
	publish("main 2")
	git(t, f.source, "checkout", "-q", "-b", "feature/x")
	branch = "feature/x"
	for i := 0; i < 3; i++ {
		publish(fmt.Sprintf("feature %d", i))
	}
	list, _ := brokerStore{root: f.cfg.State}.generations("game")
	count := map[string]int{}
	for _, g := range list {
		count[branchOf(g)]++
	}
	if count["main"] != 2 || count["feature/x"] != 2 {
		t.Fatalf("kept per branch %v", count)
	}
	// An explicit label names the branch outright.
	if pub, _ := publishOutput(f.cfg, "game", map[string]string{"branch": "release"}); pub.Branch != "release" || pub.Commit != "" {
		t.Fatalf("labelled publication %+v", pub)
	}
	f.start()
	dest := filepath.Join(f.root, "dest")
	cfg := f.pullConfig(dest)
	cfg.Branch = "main"
	got, err := pullOutput(cfg, io.Discard)
	if err != nil || got.Branch != "main" {
		t.Fatalf("pull main %+v %v", got, err)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "a.uasset")); string(b) != "main 2" {
		t.Fatalf("main pull got %q", b)
	}
	cfg.Branch = "feature/x"
	if _, err := pullOutput(cfg, io.Discard); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(filepath.Join(dest, "a.uasset")); string(b) != "feature 2" {
		t.Fatalf("feature pull got %q", b)
	}
	cfg.Branch = "nope"
	if _, err := pullOutput(cfg, io.Discard); err == nil || !strings.Contains(err.Error(), "nope") {
		t.Fatalf("a missing branch: %v", err)
	}
}

func TestIncludePatternsSelectBinaries(t *testing.T) {
	for _, c := range []struct {
		pattern, path string
		ok            bool
	}{
		{"Binaries/**", "Binaries/Win64/Game.exe", true},
		{"Binaries/**", "Content/a.uasset", false},
		{"Plugins/*/Binaries/**", "Plugins/Fx/Binaries/Win64/x.dll", true},
		{"Plugins/*/Binaries/**", "Plugins/Fx/Content/x.uasset", false},
		{"Engine/Plugins/**/Binaries/Win64/**", "Engine/Plugins/A/B/Binaries/Win64/y.dll", true},
		{"*.pak", "a.pak", true},
		{"*.pak", "x/a.pak", false},
	} {
		if matchGlob(c.pattern, c.path) != c.ok {
			t.Fatalf("%s vs %s", c.pattern, c.path)
		}
	}
	if !dirMayMatch("Plugins/*/Binaries/**", "Plugins/Fx") || dirMayMatch("Plugins/*/Binaries/**", "Content") || !dirMayMatch("Engine/Plugins/**/Binaries/**", "Engine/Plugins/A/B/C") {
		t.Fatal("directory pruning is wrong")
	}
}

func TestBinariesRecordProjectAndEngineBranches(t *testing.T) {
	f := newBrokerFixture(t, "store")
	project, engine := f.source, filepath.Join(f.root, "engine")
	for _, repo := range []struct{ dir, branch string }{{project, "main"}, {engine, "release-x"}} {
		if err := os.MkdirAll(repo.dir, 0700); err != nil {
			t.Fatal(err)
		}
		git(t, repo.dir, "init", "-q", "-b", repo.branch)
		git(t, repo.dir, "commit", "-q", "--allow-empty", "-m", "start")
	}
	writeFile(t, filepath.Join(project, "Binaries", "Win64", "Game.exe"), []byte("exe"))
	writeFile(t, filepath.Join(project, "Plugins", "Fx", "Binaries", "Win64", "Fx.dll"), []byte("dll"))
	writeFile(t, filepath.Join(project, "Content", "a.uasset"), []byte("not a binary"))
	writeFile(t, filepath.Join(project, "Binaries", "Win64", "Game.pdb"), []byte("symbols"))
	o := &f.cfg.Outputs[0]
	o.Kind, o.Parts = "binaries", nil
	o.Include = []string{"Binaries/**", "Plugins/*/Binaries/**"}
	o.Exclude = []string{"**/*.pdb"}
	o.Sources = []BrokerSourceRef{{Name: "project", Repo: project}, {Name: "engine", Repo: engine}}
	f.cfg.Listen = []string{"127.0.0.1:7450"}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Outputs[0].SettleSeconds = -1
	f.cfg.Listen = []string{"127.0.0.1:0"}
	labels := map[string]string{"engine.branch": "release-y"}
	if !haveGit() {
		labels["branch"] = "main"
	}
	pub, err := publishOutput(f.cfg, "game", labels)
	if err != nil || pub.Files != 2 || pub.Branch != "main" {
		t.Fatalf("binaries publication %+v %v", pub, err)
	}
	g, _ := (brokerStore{root: f.cfg.State}).generation("game", pub.Generation)
	if g.Kind != "binaries" || g.Sources["project"].Branch != "main" || g.Sources["engine"].Branch != "release-y" || (haveGit() && len(g.Sources["project"].Commit) != 40) {
		t.Fatalf("sources %+v", g.Sources)
	}
	f.start()
	client, _ := newBrokerClient(f.pullConfig(filepath.Join(f.root, "x")))
	s, err := fetchStatus(client)
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	renderStatus(&out, s)
	text := out.String()
	if !strings.Contains(text, "Binaries\n") || !strings.Contains(text, "project main") || !strings.Contains(text, "engine release-y") {
		t.Fatalf("terminal view:\n%s", text)
	}
	examples := pullExamples(f.pullConfig("x"), s)
	if len(examples) != 1 || examples[0].Kind != "Binaries" || !strings.Contains(examples[0].JSON, `"branch": "main"`) {
		t.Fatalf("examples %+v", examples)
	}
}
