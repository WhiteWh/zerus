package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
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
	done := make(chan error, 1)
	f.done = done
	ready := make(chan string, 1)
	go func() {
		done <- serveBrokerUntil(ctx, f.cfg, func(addresses []string) { ready <- addresses[0] })
	}()
	select {
	case f.endpoint = <-ready:
	case err := <-done:
		f.t.Fatal(err)
	case <-time.After(10 * time.Second):
		f.t.Fatal("broker did not start")
	}
	f.t.Cleanup(func() { cancel(); err := <-done; done <- err })
}

// restart stops the broker, waits and starts it again on the same address,
// as an operator restarting broker-serve does; stopped runs once it is down.
func (f *brokerFixture) restart(down time.Duration, stopped func()) {
	f.stop()
	err := <-f.done
	f.done <- err
	stopped()
	time.Sleep(down)
	f.cfg.Listen = []string{strings.TrimPrefix(f.endpoint, "https://")}
	f.start()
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
}

func TestWebFaceServesSeveralBrokersAndFetchesForAPerson(t *testing.T) {
	f := newBrokerFixture(t, "store")
	writeFile(t, filepath.Join(f.source, "maps", "first", "a.umap"), []byte("first map"))
	writeFile(t, filepath.Join(f.source, "big.bin"), randomBytes(t, int(MiB)+3))
	pub, err := publishOutput(f.cfg, "game", map[string]string{"branch": "main"})
	if err != nil {
		t.Fatal(err)
	}
	f.start()
	clientPath := filepath.Join(f.root, "client", "brokers.json")
	writeFile(t, clientPath, []byte("{}"))
	cfg := &BrokerClientConfig{Identity: f.client, State: filepath.Join(f.root, "client", "state"),
		Brokers: []BrokerRef{{Name: "first", Endpoint: f.endpoint, Broker: f.broker}, {Name: "gone", Endpoint: "https://127.0.0.1:9", Broker: f.broker}}}
	s := &webServer{path: clientPath, launch: "launch", token: "secret", origin: "http://127.0.0.1:7451", cfg: cfg, clients: map[string]*brokerClient{}, catalog: map[string][]BrokerEntry{}}
	call := func(method, target string, body any, headers map[string]string) (int, []byte) {
		var reader io.Reader
		if body != nil {
			b, _ := json.Marshal(body)
			reader = bytes.NewReader(b)
		}
		req, _ := http.NewRequest(method, "http://127.0.0.1:7451"+target, reader)
		req.Host = "127.0.0.1:7451"
		req.AddCookie(&http.Cookie{Name: launchCookie, Value: "launch"})
		for k, v := range headers {
			req.Header.Set(k, v)
		}
		rec := &recorder{header: http.Header{}, code: 200}
		s.ServeHTTP(rec, req)
		return rec.code, rec.body.Bytes()
	}
	token := map[string]string{"X-Broker-Token": "secret", "Origin": "http://127.0.0.1:7451"}
	code, body := call("GET", "/api/status", nil, nil)
	var status struct {
		Brokers []webBroker `json:"brokers"`
		Client  struct {
			Fingerprint string `json:"fingerprint"`
		} `json:"client"`
	}
	json.Unmarshal(body, &status)
	if code != 200 || len(status.Brokers) != 2 || !status.Brokers[0].Online || status.Brokers[1].Online || status.Client.Fingerprint != f.clientFP {
		t.Fatalf("status %d %s", code, body)
	}
	if len(status.Brokers[0].Groups) != 1 || status.Brokers[0].Groups[0].Outputs[0].Name != "game" {
		t.Fatalf("groups %+v", status.Brokers[0].Groups)
	}
	dest := filepath.Join(f.root, "fetched")
	request := map[string]any{"broker": "first", "output": "game", "branch": "main", "generation": pub.Generation, "destination": dest}
	if code, _ := call("POST", "/api/pull", request, nil); code != 403 {
		t.Fatalf("a pull without the page's token: %d", code)
	}
	if code, _ := call("POST", "/api/pull", request, map[string]string{"X-Broker-Token": "secret", "Origin": "http://evil.example"}); code != 403 {
		t.Fatalf("a pull from another origin: %d", code)
	}
	if code, body := call("POST", "/api/pull", request, token); code != 200 {
		t.Fatalf("pull %d %s", code, body)
	}
	deadline := time.Now().Add(20 * time.Second)
	for {
		s.mu.Lock()
		pull := s.pulls[0]
		state, done, total, result, failure := pull.State, pull.Done, pull.Total, pull.Result, pull.Error
		s.mu.Unlock()
		if state == "done" {
			if done != 2 || total != 2 || result == nil || result.Full != 2 {
				t.Fatalf("finished pull %d of %d %+v", done, total, result)
			}
			break
		}
		if state == "failed" || time.Now().After(deadline) {
			t.Fatalf("pull %s %s", state, failure)
		}
		time.Sleep(50 * time.Millisecond)
	}
	sameTree(t, f.source, dest, "scratch")
	code, body = call("GET", "/api/browse?broker=first&output=game&generation="+pub.Generation+"&dir=maps", nil, nil)
	if code != 200 || !strings.Contains(string(body), `"name":"first"`) {
		t.Fatalf("browse %d %s", code, body)
	}
	code, body = call("GET", "/api/browse?broker=first&output=game&generation="+pub.Generation+"&find=a.umap", nil, nil)
	if code != 200 || !strings.Contains(string(body), "maps/first/a.umap") {
		t.Fatalf("find %d %s", code, body)
	}
	key := entryKey("maps/first/a.umap")
	file := "/api/file?broker=first&output=game&generation=" + pub.Generation + "&key=" + key + "&name=a.umap"
	if code, _ := call("GET", file, nil, nil); code != 403 {
		t.Fatalf("a download without the token: %d", code)
	}
	if code, body := call("GET", file+"&token=secret", nil, nil); code != 200 || string(body) != "first map" {
		t.Fatalf("download %d %q", code, body)
	}
	conn := fmt.Sprintf(`{"endpoints":["%s"],"broker_fingerprint":"%s"}`, f.endpoint, f.broker)
	if code, body := call("POST", "/api/brokers/add", map[string]string{"name": "second", "connection": conn}, token); code != 200 {
		t.Fatalf("add %d %s", code, body)
	}
	if code, _ := call("POST", "/api/brokers/remove", map[string]string{"name": "gone"}, token); code != 200 {
		t.Fatal("remove")
	}
	saved, _ := loadClientConfig(clientPath)
	if len(saved.Brokers) != 2 || saved.Brokers[0].Name != "first" || saved.Brokers[1].Name != "second" {
		t.Fatalf("saved %+v", saved.Brokers)
	}
	if code, _ := call("GET", "/api/status", nil, map[string]string{}); code != 200 {
		t.Fatal("status after edits")
	}
	req, _ := http.NewRequest("GET", "http://evil.example/api/status", nil)
	req.AddCookie(&http.Cookie{Name: launchCookie, Value: "launch"})
	rec := &recorder{header: http.Header{}, code: 200}
	s.ServeHTTP(rec, req)
	if rec.code != 403 {
		t.Fatal("a foreign Host was served")
	}
	// Without the launch secret nothing is served, not even the status.
	req, _ = http.NewRequest("GET", "http://127.0.0.1:7451/api/status", nil)
	req.Host = "127.0.0.1:7451"
	rec = &recorder{header: http.Header{}, code: 200}
	s.ServeHTTP(rec, req)
	if rec.code != 403 {
		t.Fatal("the status was served without the launch secret")
	}
	for _, k := range []string{"wrong", ""} {
		req, _ = http.NewRequest("GET", "http://127.0.0.1:7451/open?k="+k, nil)
		req.Host = "127.0.0.1:7451"
		rec = &recorder{header: http.Header{}, code: 200}
		s.ServeHTTP(rec, req)
		if rec.code != 403 {
			t.Fatal("a wrong launch secret opened the page")
		}
	}
	req, _ = http.NewRequest("GET", "http://127.0.0.1:7451/open?k=launch", nil)
	req.Host = "127.0.0.1:7451"
	rec = &recorder{header: http.Header{}, code: 200}
	s.ServeHTTP(rec, req)
	if rec.code != http.StatusSeeOther || !strings.Contains(rec.header.Get("Set-Cookie"), "HttpOnly") {
		t.Fatalf("the launch address did not set the cookie: %d %v", rec.code, rec.header)
	}
	// The page Zerus embeds: the secret travels in the page and as a header;
	// only the Zerus window may frame it, and a wrong secret gets nothing.
	serve := func(target string, header map[string]string) *recorder {
		req, _ := http.NewRequest("GET", "http://127.0.0.1:7451"+target, nil)
		req.Host = "127.0.0.1:7451"
		for k, v := range header {
			req.Header.Set(k, v)
		}
		rec := &recorder{header: http.Header{}, code: 200}
		s.ServeHTTP(rec, req)
		return rec
	}
	if rec := serve("/embed?k=wrong", nil); rec.code != 403 || strings.Contains(rec.body.String(), "launch") {
		t.Fatalf("a wrong secret embedded the page: %d", rec.code)
	}
	rec = serve("/embed?k=launch", nil)
	if rec.code != 200 || !strings.Contains(rec.body.String(), `name="broker-launch" content="launch"`) ||
		!strings.Contains(rec.header.Get("Content-Security-Policy"), "frame-ancestors 'self' http://tauri.localhost") {
		t.Fatalf("embed %d %v", rec.code, rec.header)
	}
	if rec := serve("/api/status", map[string]string{"X-Broker-Launch": "launch"}); rec.code != 200 {
		t.Fatalf("the embedded page's header was refused: %d", rec.code)
	}
	if rec := serve("/api/status", map[string]string{"X-Broker-Launch": "wrong"}); rec.code != 403 {
		t.Fatal("a wrong header was accepted")
	}
	// The script and style hold no secret and load without it.
	if rec := serve("/app.js", nil); rec.code != 200 || !strings.Contains(rec.body.String(), "X-Broker-Launch") {
		t.Fatalf("app.js %d", rec.code)
	}
	if !processAlive(os.Getpid()) || processAlive(0x7ffffff0) {
		t.Fatal("processAlive")
	}
}

type recorder struct {
	header http.Header
	body   bytes.Buffer
	code   int
}

func (r *recorder) Header() http.Header         { return r.header }
func (r *recorder) Write(b []byte) (int, error) { return r.body.Write(b) }
func (r *recorder) WriteHeader(code int)        { r.code = code }

func TestTestReportsBecomeTestRuns(t *testing.T) {
	junit := []byte(`<?xml version="1.0"?><testsuites><testsuite name="a">
<testcase classname="Game.Math" name="adds"/><testcase classname="Game.Math" name="divides"><failure message="x"/></testcase>
<testcase name="later"><skipped/></testcase></testsuite><testsuite name="b"><testcase name="io"><error/></testcase></testsuite></testsuites>`)
	s, err := parseTestReport(junit)
	if err != nil || s.Passed != 1 || s.Failed != 2 || s.Skipped != 1 || s.Failures[0] != "Game.Math.divides" {
		t.Fatalf("junit %+v %v", s, err)
	}
	automation := []byte(`{"succeeded":1,"failed":1,"tests":[{"testDisplayName":"A","fullTestPath":"Project.A","state":"Success"},
{"testDisplayName":"B","fullTestPath":"Project.B","state":"Fail"},{"testDisplayName":"C","fullTestPath":"Project.C","state":"NotRun"}]}`)
	s, err = parseTestReport(automation)
	if err != nil || s.Passed != 1 || s.Failed != 1 || s.Skipped != 1 || s.Failures[0] != "Project.B" {
		t.Fatalf("automation %+v %v", s, err)
	}
	if _, err := parseTestReport([]byte("plain text")); err == nil {
		t.Fatal("a non-report was accepted")
	}
	var log ueProgress
	log.feed("LogAutomationController: Display: Test Completed. Result={Success} Name={A} Path={Project.A}")
	log.feed("LogAutomationController: Error: Test Completed. Result={Fail} Name={B} Path={Project.B}")
	if f := log.fields(); f["kind"] != "test" || f["passed"] != "1" || f["failed"] != "1" || log.Tests.Failures[0] != "Project.B" {
		t.Fatalf("log tests %v %+v", f, log.Tests)
	}

	f := newBrokerFixture(t, "store")
	id, err := startJob(f.cfg, "unit", map[string]string{"kind": "test", "output": "game", "generation": "x"})
	if err != nil {
		t.Fatal(err)
	}
	report := filepath.Join(f.root, "report.xml")
	writeFile(t, report, junit)
	if err := testCommand(f.cfg, []string{id, report}); err != nil {
		t.Fatal(err)
	}
	jobs := readJobs(f.cfg, 1)
	if jobs[0].State != "failed" || jobs[0].Fields["failed"] != "2" || jobs[0].Fields["output"] != "game" || len(jobs[0].Failures) != 2 {
		t.Fatalf("test run %+v", jobs[0])
	}
}

func TestOnlyAdminClientsDeleteBuilds(t *testing.T) {
	f := newBrokerFixture(t, "store")
	writeFile(t, filepath.Join(f.source, "a.bin"), randomBytes(t, 64*1024))
	first, err := publishOutput(f.cfg, "game", map[string]string{"branch": "main"})
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(f.source, "a.bin"), randomBytes(t, 64*1024))
	if _, err := publishOutput(f.cfg, "game", map[string]string{"branch": "main"}); err != nil {
		t.Fatal(err)
	}
	f.start()
	client, _ := newBrokerClient(f.pullConfig(filepath.Join(f.root, "x")))
	del := func(body string) (int, string) {
		resp, err := client.do("POST", "/broker/v1/outputs/game/delete", strings.NewReader(body), map[string]string{"Content-Type": "application/json"})
		if err != nil {
			return 0, err.Error()
		}
		defer resp.Body.Close()
		b, _ := io.ReadAll(resp.Body)
		return resp.StatusCode, string(b)
	}
	var status struct {
		Outputs []struct {
			Manage bool `json:"manage"`
		} `json:"outputs"`
	}
	client.getJSON("/broker/v1/status", &status)
	if status.Outputs[0].Manage {
		t.Fatal("a plain client may manage")
	}
	if _, msg := del(`{"generation":"` + first.Generation + `"}`); !strings.Contains(msg, "403") {
		t.Fatalf("a plain client deleted: %s", msg)
	}
	if _, err := accessCommand(f.cfg, []string{"add", "tester", f.clientFP, "admin"}); err != nil {
		t.Fatal(err)
	}
	client.getJSON("/broker/v1/status", &status)
	if !status.Outputs[0].Manage {
		t.Fatal("an admin client may not manage")
	}
	if code, msg := del(`{"generation":"` + first.Generation + `"}`); code != 202 {
		t.Fatalf("admin delete %d %s", code, msg)
	}
	deadline := time.Now().Add(10 * time.Second)
	for {
		list, _ := (brokerStore{root: f.cfg.State}).generations("game")
		if len(list) == 1 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("%d generations left", len(list))
		}
		time.Sleep(50 * time.Millisecond)
	}
	jobs := readJobs(f.cfg, 1)
	for jobs[0].State == "running" && time.Now().Before(deadline) {
		time.Sleep(50 * time.Millisecond)
		jobs = readJobs(f.cfg, 1)
	}
	if jobs[0].Name != "delete" || jobs[0].State != "succeeded" || jobs[0].Fields["by"] != "tester" || jobs[0].Fields["removed"] != "1" {
		t.Fatalf("delete job %+v", jobs[0])
	}
	if code, _ := del(`{"branch":"main"}`); code != 202 {
		t.Fatal("branch delete")
	}
	if code, msg := del(`{}`); code != 0 || !strings.Contains(msg, "400") {
		t.Fatalf("an empty delete: %d %s", code, msg)
	}
	// The branch deletion runs on; the test ends once it has finished.
	for jobs = readJobs(f.cfg, 1); jobs[0].State == "running" && time.Now().Before(deadline.Add(10*time.Second)); jobs = readJobs(f.cfg, 1) {
		time.Sleep(50 * time.Millisecond)
	}
}

func TestDevicesAreHeldByPeopleAndTestJobs(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Devices = []BrokerDevice{{Name: "console-a", Kind: "console", Label: "dev kit"}, {Name: "phone-b", Kind: "mobile"}}
	f.cfg.Listen = []string{"127.0.0.1:7450"}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Listen = []string{"127.0.0.1:0"}
	// A person reserves; another holder is refused with who holds it and until when.
	s, err := changeDevice(f.cfg, "console-a", deviceChange{Action: "reserve", Holder: "alex", Purpose: "manual check", Minutes: 30})
	if err != nil || s.State != "busy" || s.Holder != "alex" || s.Expected == "" {
		t.Fatalf("reserve %+v %v", s, err)
	}
	if _, err := changeDevice(f.cfg, "console-a", deviceChange{Action: "reserve", Holder: "sam"}); err == nil || !strings.Contains(err.Error(), "alex") {
		t.Fatalf("a second holder: %v", err)
	}
	if _, err := changeDevice(f.cfg, "console-a", deviceChange{Action: "release", Holder: "sam"}); err == nil {
		t.Fatal("someone else released the reservation")
	}
	// A test job on a held device does not start.
	quiet := func(args ...string) error {
		old := os.Stdout
		_, w, _ := os.Pipe()
		os.Stdout = w
		defer func() { w.Close(); os.Stdout = old }()
		return jobCommand(f.cfg, args)
	}
	if err := quiet("start", "smoke", "kind=test", "device=console-a"); err == nil {
		t.Fatal("a test started on a held device")
	}
	if _, err := changeDevice(f.cfg, "console-a", deviceChange{Action: "release", Holder: "alex"}); err != nil {
		t.Fatal(err)
	}
	// Earlier runs give the expected end; the job holds the device until it finishes.
	recordDuration(f.cfg, "smoke", 600)
	recordDuration(f.cfg, "smoke", 1200)
	recordDuration(f.cfg, "smoke", 900)
	id, err := startJob(f.cfg, "smoke", map[string]string{"kind": "test", "device": "console-a", "output": "game"})
	if err != nil {
		t.Fatal(err)
	}
	if err := jobTakesDevice(f.cfg, id, "smoke", map[string]string{"kind": "test", "device": "console-a", "output": "game"}); err != nil {
		t.Fatal(err)
	}
	d, _ := f.cfg.device("console-a")
	held := readDevice(f.cfg, d)
	end, _ := time.Parse(time.RFC3339, held.Expected)
	if held.State != "busy" || held.Job != id || held.Purpose != "smoke on game" || time.Until(end) < 14*time.Minute || time.Until(end) > 16*time.Minute {
		t.Fatalf("held by the job %+v", held)
	}
	if err := updateJob(f.cfg, id, "succeeded", map[string]string{"passed": "3"}); err != nil {
		t.Fatal(err)
	}
	if s := readDevice(f.cfg, d); s.State != "free" {
		t.Fatalf("the finished job kept the device: %+v", s)
	}
	// The service lists devices with the caller's rights; only an admin marks maintenance.
	f.start()
	client, _ := newBrokerClient(f.pullConfig(filepath.Join(f.root, "x")))
	var status struct {
		Devices []DeviceState `json:"devices"`
	}
	if err := client.getJSON("/broker/v1/status", &status); err != nil || len(status.Devices) != 2 || !status.Devices[0].Reserve || status.Devices[0].Manage {
		t.Fatalf("devices %+v %v", status.Devices, err)
	}
	post := func(body string) int {
		resp, err := client.do("POST", "/broker/v1/devices/phone-b", strings.NewReader(body), map[string]string{"Content-Type": "application/json"})
		if err != nil {
			if strings.Contains(err.Error(), "(409)") {
				return 409
			}
			if strings.Contains(err.Error(), "(403)") {
				return 403
			}
			return 0
		}
		resp.Body.Close()
		return resp.StatusCode
	}
	if code := post(`{"action":"reserve","purpose":"perf","minutes":60}`); code != 200 {
		t.Fatalf("reserve over the service: %d", code)
	}
	if code := post(`{"action":"maintenance"}`); code != 409 {
		t.Fatalf("a plain client marked maintenance: %d", code)
	}
	if code := post(`{"action":"release"}`); code != 200 {
		t.Fatalf("the holder's release: %d", code)
	}
}

func TestAskFirstDevicesNeedAPersonsPermission(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Devices = []BrokerDevice{{Name: "kit-1", Kind: "console", Serial: "SN-1", Address: "10.0.0.7", Owner: "alex", Restricted: true}}
	f.cfg.Listen = []string{"127.0.0.1:7450"}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Listen = []string{"127.0.0.1:0"}
	d, _ := f.cfg.device("kit-1")
	if s := readDevice(f.cfg, d); !s.Restricted || s.Serial != "SN-1" || s.Owner != "alex" {
		t.Fatalf("state %+v", s)
	}
	// An agent's job without a person's permission is refused; with it, it runs.
	id, _ := startJob(f.cfg, "smoke", nil)
	if err := jobTakesDevice(f.cfg, id, "smoke", map[string]string{"device": "kit-1"}); err == nil || !strings.Contains(err.Error(), "ask first") {
		t.Fatalf("an agent took an ask-first device: %v", err)
	}
	if err := jobTakesDevice(f.cfg, id, "smoke", map[string]string{"device": "kit-1", "allowed_by": "alex"}); err != nil {
		t.Fatal(err)
	}
	if _, err := changeDevice(f.cfg, "kit-1", deviceChange{Action: "release", Holder: "job smoke"}); err != nil {
		t.Fatal(err)
	}
	// A person may reserve it from the page.
	if _, err := changeDevice(f.cfg, "kit-1", deviceChange{Action: "reserve", Holder: "sam", Person: true}); err != nil {
		t.Fatal(err)
	}
	if _, err := changeDevice(f.cfg, "kit-1", deviceChange{Action: "release", Holder: "sam"}); err != nil {
		t.Fatal(err)
	}
	// Only an admin lifts the mark; it survives reservations; then agents need no permission.
	if _, err := changeDevice(f.cfg, "kit-1", deviceChange{Action: "allow", Holder: "sam"}); err == nil {
		t.Fatal("a plain client lifted the mark")
	}
	if s, err := changeDevice(f.cfg, "kit-1", deviceChange{Action: "allow", Holder: "alex", Force: true}); err != nil || s.Restricted || s.PolicyBy != "alex" {
		t.Fatalf("allow %+v %v", s, err)
	}
	if err := jobTakesDevice(f.cfg, id, "smoke", map[string]string{"device": "kit-1"}); err != nil {
		t.Fatalf("an allowed device refused an agent: %v", err)
	}
	if s := readDevice(f.cfg, d); s.Restricted || s.State != "busy" {
		t.Fatalf("after allow %+v", s)
	}
	if _, err := changeDevice(f.cfg, "kit-1", deviceChange{Action: "release", Holder: "job smoke"}); err != nil {
		t.Fatal(err)
	}
	if s, _ := changeDevice(f.cfg, "kit-1", deviceChange{Action: "restrict", Holder: "alex", Force: true}); !s.Restricted {
		t.Fatal("the mark did not come back")
	}
}

func TestUnknownClientsAskAndAnAdminAdmitsThem(t *testing.T) {
	f := newBrokerFixture(t, "store")
	writeFile(t, filepath.Join(f.source, "a.txt"), []byte("a"))
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	stranger, strangerFP := makeIdentity(t, filepath.Join(f.root, "stranger"))
	cfg := f.pullConfig(filepath.Join(f.root, "dest"))
	cfg.Identity = stranger
	asker, err := newBrokerClient(cfg)
	if err != nil {
		t.Fatal(err)
	}
	post := func(c *brokerClient, path, body string) (string, error) {
		resp, err := c.do("POST", path, strings.NewReader(body), map[string]string{"Content-Type": "application/json"})
		if err != nil {
			return "", err
		}
		defer resp.Body.Close()
		b, _ := io.ReadAll(resp.Body)
		return string(b), nil
	}
	// An unknown client is served nothing but the request.
	if _, err := pullOutput(cfg, io.Discard); err == nil {
		t.Fatal("an unknown client was served")
	}
	var probe map[string]any
	if err := asker.getJSON("/broker/v1/status", &probe); err == nil {
		t.Fatal("an unknown client read the status")
	}
	if _, err := post(asker, "/broker/v1/access", `{"action":"admit","fingerprint":"`+strangerFP+`","name":"me"}`); err == nil {
		t.Fatal("an unknown client admitted itself")
	}
	if body, err := post(asker, "/broker/v1/access-request", `{"name":"alex@pc 1"}`); err != nil || !strings.Contains(body, "requested") {
		t.Fatalf("request %q %v", body, err)
	}
	// A plain client sees no requests; an admin does, and admits.
	admin, _ := newBrokerClient(f.pullConfig(filepath.Join(f.root, "x")))
	var status struct {
		Requests []AccessRequest `json:"access_requests"`
	}
	admin.getJSON("/broker/v1/status", &status)
	if len(status.Requests) != 0 {
		t.Fatal("a plain client saw access requests")
	}
	if _, err := post(admin, "/broker/v1/access", `{"action":"admit","fingerprint":"`+strangerFP+`","name":"alex"}`); err == nil {
		t.Fatal("a plain client admitted someone")
	}
	if _, err := accessCommand(f.cfg, []string{"add", "tester", f.clientFP, "admin"}); err != nil {
		t.Fatal(err)
	}
	admin.getJSON("/broker/v1/status", &status)
	if len(status.Requests) != 1 || status.Requests[0].Name != "alex-pc-1" || status.Requests[0].Fingerprint != strangerFP {
		t.Fatalf("requests %+v", status.Requests)
	}
	if _, err := post(admin, "/broker/v1/access", `{"action":"admit","fingerprint":"`+strangerFP+`","name":"tester"}`); err == nil {
		t.Fatal("an admit took another client's name")
	}
	if body, err := post(admin, "/broker/v1/access", `{"action":"admit","fingerprint":"`+strangerFP+`","name":"alex"}`); err != nil || !strings.Contains(body, "admitted") {
		t.Fatalf("admit %q %v", body, err)
	}
	if _, err := pullOutput(cfg, io.Discard); err != nil {
		t.Fatalf("an admitted client was refused: %v", err)
	}
	if body, _ := post(asker, "/broker/v1/access-request", `{"name":"again"}`); !strings.Contains(body, "admitted") {
		t.Fatalf("an admitted client's request: %q", body)
	}
	admin.getJSON("/broker/v1/status", &status)
	if len(status.Requests) != 0 {
		t.Fatalf("the admitted request stayed: %+v", status.Requests)
	}
	// One address cannot flood the list.
	for i := 0; i < maxRequestsPerHost+1; i++ {
		other, _ := makeIdentity(t, filepath.Join(f.root, fmt.Sprintf("flood%d", i)))
		c := *cfg
		c.Identity = other
		client, _ := newBrokerClient(&c)
		_, err := post(client, "/broker/v1/access-request", `{"name":"x"}`)
		if (i < maxRequestsPerHost) != (err == nil) {
			t.Fatalf("request %d: %v", i, err)
		}
	}
	admin.getJSON("/broker/v1/status", &status)
	if len(status.Requests) != maxRequestsPerHost {
		t.Fatalf("%d requests kept", len(status.Requests))
	}
	if body, err := post(admin, "/broker/v1/access", `{"action":"dismiss","fingerprint":"`+status.Requests[0].Fingerprint+`"}`); err != nil || !strings.Contains(body, "dismissed") {
		t.Fatalf("dismiss %q %v", body, err)
	}
	if requestName("  ") != "request" || requestName("Иван") != "request" || requestName(`a/b\c`) != "a-b-c" {
		t.Fatal("requestName")
	}
}

func TestAccessRequestsKeepTheirFirstNameAndAreNeverPushedOut(t *testing.T) {
	cfg := &BrokerConfig{State: t.TempDir()}
	now := time.Now()
	key := func(i int) string { return fmt.Sprintf("%064x", i) }
	if err := recordRequest(cfg, key(1), "bob", "10.0.0.7", now); err != nil {
		t.Fatal(err)
	}
	// Asking again keeps the first name and address; soon after, nothing changes.
	if err := recordRequest(cfg, key(1), "mallory", "10.0.0.8", now.Add(time.Minute)); err != nil {
		t.Fatal(err)
	}
	if err := recordRequest(cfg, key(1), "mallory", "10.0.0.8", now.Add(10*time.Minute)); err != nil {
		t.Fatal(err)
	}
	q := pendingRequests(cfg)
	if len(q) != 1 || q[0].Name != "bob" || q[0].Address != "10.0.0.7" || q[0].Count != 2 {
		t.Fatalf("requests %+v", q)
	}
	// A full list refuses new keys instead of dropping the ones it holds.
	for i := 2; i <= maxRequests; i++ {
		if err := recordRequest(cfg, key(i), "x", fmt.Sprintf("10.1.%d.%d", i/250, i%250), now); err != nil {
			t.Fatalf("request %d: %v", i, err)
		}
	}
	if err := recordRequest(cfg, key(999), "late", "10.2.0.1", now); !errors.Is(err, errRequestsFull) {
		t.Fatalf("a full list took a new key: %v", err)
	}
	kept := false
	for _, q := range pendingRequests(cfg) {
		kept = kept || q.Name == "bob"
	}
	if q := pendingRequests(cfg); len(q) != maxRequests || !kept {
		t.Fatalf("%d requests, bob kept %v", len(q), kept)
	}
	// A key admitted from the shell leaves the requests.
	if _, err := accessCommand(cfg, []string{"add", "bob", key(1)}); err != nil {
		t.Fatal(err)
	}
	for _, q := range pendingRequests(cfg) {
		if q.Fingerprint == key(1) {
			t.Fatal("an admitted key is still requested")
		}
	}
	// An admit never replaces an admitted client.
	if _, err := changeClients(cfg, []string{"add", "bob2", key(1)}, "refuse"); !errors.Is(err, errAlreadyAdmitted) {
		t.Fatalf("re-admit: %v", err)
	}
	if _, err := changeClients(cfg, []string{"add", "bob", key(2)}, "refuse"); !errors.Is(err, errNameTaken) {
		t.Fatalf("taken name: %v", err)
	}
	if requestHost("[2001:db8:1:2:aaaa::1]:443") != requestHost("[2001:db8:1:2:bbbb::9]:443") || requestHost("10.0.0.7:1") != "10.0.0.7" {
		t.Fatal("requestHost")
	}
}

func TestRemoteAgentsReserveDevicesOnlyWithPermission(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Devices = []BrokerDevice{{Name: "kit-1", Kind: "console", Serial: "SN-1", Restricted: true}, {Name: "kit-2", Kind: "console", Serial: "SN-2"}}
	f.cfg.Listen = []string{"127.0.0.1:7450"}
	if err := f.cfg.normalize(); err != nil {
		t.Fatal(err)
	}
	f.cfg.Listen = []string{"127.0.0.1:0"}
	f.start()
	client, _ := newBrokerClient(f.pullConfig(filepath.Join(f.root, "x")))
	act := func(device, body string) (string, error) {
		resp, err := client.do("POST", "/broker/v1/devices/"+device, strings.NewReader(body), map[string]string{"Content-Type": "application/json"})
		if err != nil {
			return "", err
		}
		defer resp.Body.Close()
		b, _ := io.ReadAll(resp.Body)
		return string(b), nil
	}
	if _, err := act("kit-1", `{"action":"reserve","purpose":"smoke","minutes":30,"agent":true}`); err == nil || !strings.Contains(err.Error(), "ask first") {
		t.Fatalf("a remote agent took an ask-first device: %v", err)
	}
	if body, err := act("kit-1", `{"action":"reserve","purpose":"smoke","minutes":30,"agent":true,"allowed_by":"alex"}`); err != nil || !strings.Contains(body, `"busy"`) {
		t.Fatalf("with permission %q %v", body, err)
	}
	if _, err := act("kit-1", `{"action":"release","agent":true}`); err != nil {
		t.Fatal(err)
	}
	if body, err := act("kit-2", `{"action":"reserve","purpose":"smoke","agent":true}`); err != nil || !strings.Contains(body, `"busy"`) {
		t.Fatalf("an open device %q %v", body, err)
	}
}
