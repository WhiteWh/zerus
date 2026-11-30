// Broker module "ue" (switched on by "modules": {"ue": {}}): follow an Unreal
// automation or cook log into a broker job, and detect a project's outputs
// for the setup agent. Only the engine's own standard log lines are read;
// project, platform and part names come from the folders and configuration.
package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"
	"unicode/utf16"

	"golang.org/x/sys/windows/registry"
	"os/exec"
)

var (
	ueCommand  = regexp.MustCompile(`\*{10} ([A-Z]+) COMMAND (STARTED|COMPLETED) \*{10}`)
	ueCooked   = regexp.MustCompile(`Cooked packages (\d+) Packages Remain (\d+) Total (\d+)`)
	ueExit     = regexp.MustCompile(`AutomationTool exiting with ExitCode=(-?\d+)`)
	ueSummary  = regexp.MustCompile(`\b(Success|Failure) - (\d+) error\(s\), (\d+) warning\(s\)`)
	ueBuildOK  = regexp.MustCompile(`\bBUILD SUCCESSFUL\b`)
	ueErrorTag = regexp.MustCompile(`(?i)\berror\b:`)
	ueTest     = regexp.MustCompile(`Test Completed\. Result=\{(\w+)\} Name=\{([^}]*)\} Path=\{([^}]*)\}`)
)

// ueProgress is what a log has shown so far.
type ueProgress struct {
	Stage    string
	Cooked   int
	Remain   int
	Total    int
	Errors   int
	ExitCode *int
	Success  *bool
	LastLine string
	Tests    TestSummary
}

// feed reads one log line.
func (p *ueProgress) feed(line string) {
	if m := ueCommand.FindStringSubmatch(line); m != nil {
		stage := strings.ToLower(m[1])
		if m[2] == "STARTED" {
			p.Stage = stage
		} else if p.Stage == stage {
			p.Stage = stage + " done"
		}
	}
	if m := ueCooked.FindStringSubmatch(line); m != nil {
		p.Cooked, _ = strconv.Atoi(m[1])
		p.Remain, _ = strconv.Atoi(m[2])
		p.Total, _ = strconv.Atoi(m[3])
		if p.Stage == "" {
			p.Stage = "cook"
		}
	}
	if m := ueExit.FindStringSubmatch(line); m != nil {
		code, _ := strconv.Atoi(m[1])
		ok := code == 0
		p.ExitCode, p.Success = &code, &ok
	}
	if m := ueSummary.FindStringSubmatch(line); m != nil && p.ExitCode == nil {
		ok := m[1] == "Success"
		p.Success = &ok
	}
	if m := ueTest.FindStringSubmatch(line); m != nil {
		switch strings.ToLower(m[1]) {
		case "success", "succeeded", "successwithwarnings":
			p.Tests.Passed++
		case "fail", "failed":
			p.Tests.fail(m[3])
		default:
			p.Tests.Skipped++
		}
	}
	if ueErrorTag.MatchString(line) {
		p.Errors++
	}
	if t := strings.TrimSpace(line); t != "" {
		if len(t) > 200 {
			t = t[:200]
		}
		p.LastLine = t
	}
}

func (p *ueProgress) fields() map[string]string {
	f := map[string]string{"stage": p.Stage, "log_errors": strconv.Itoa(p.Errors)}
	if p.Total > 0 {
		f["cooked"] = strconv.Itoa(p.Cooked)
		f["remain"] = strconv.Itoa(p.Remain)
		f["total"] = strconv.Itoa(p.Total)
		f["progress"] = strconv.Itoa(100 * (p.Total - p.Remain) / p.Total)
	}
	if p.ExitCode != nil {
		f["exit_code"] = strconv.Itoa(*p.ExitCode)
	}
	if p.Tests.Passed+p.Tests.Failed+p.Tests.Skipped > 0 {
		for k, v := range p.Tests.fields() {
			f[k] = v
		}
	}
	return f
}

// logText decodes a log chunk: engine logs are UTF-8, a redirected console
// may be UTF-16LE.
func logText(b []byte, utf16le bool) string {
	if !utf16le {
		return string(b)
	}
	u := make([]uint16, len(b)/2)
	for i := range u {
		u[i] = uint16(b[2*i]) | uint16(b[2*i+1])<<8
	}
	return string(utf16.Decode(u))
}

// followLog tails a log into a job until the log reports an end, the log
// stays silent for idle, or stop is closed. It returns the job's final state.
func followLog(cfg *BrokerConfig, id, path string, idle time.Duration, stop <-chan struct{}) (string, error) {
	var offset int64
	var progress ueProgress
	var carry []byte
	utf16le := false
	decided := false
	lastGrowth := time.Now()
	lastWrite := time.Time{}
	for {
		f, err := os.Open(path)
		if err == nil {
			info, _ := f.Stat()
			if info != nil && info.Size() < offset {
				offset, carry = 0, nil // the log was replaced
			}
			if _, err := f.Seek(offset, io.SeekStart); err == nil {
				b, _ := io.ReadAll(io.LimitReader(f, 64*MiB))
				if len(b) > 0 {
					lastGrowth = time.Now()
					if !decided && offset == 0 {
						utf16le = len(b) >= 2 && (b[0] == 0xff && b[1] == 0xfe || (len(b) >= 4 && b[1] == 0 && b[3] == 0))
						decided = true
					}
					offset += int64(len(b))
					data := append(carry, b...)
					if utf16le && len(data)%2 == 1 {
						carry = data[len(data)-1:]
						data = data[:len(data)-1]
					} else {
						carry = nil
					}
					text := logText(data, utf16le)
					lines := strings.Split(text, "\n")
					if !strings.HasSuffix(text, "\n") {
						rest := lines[len(lines)-1]
						lines = lines[:len(lines)-1]
						if utf16le {
							for _, r := range utf16.Encode([]rune(rest)) {
								carry = append(carry, byte(r), byte(r>>8))
							}
						} else {
							carry = append([]byte(rest), carry...)
						}
					}
					for _, line := range lines {
						progress.feed(strings.TrimRight(line, "\r"))
					}
				}
			}
			f.Close()
		}
		if progress.Success != nil {
			state := "failed"
			if *progress.Success {
				state = "succeeded"
			}
			fields := progress.fields()
			fields["last_line"] = progress.LastLine
			if progress.Tests.Failed > 0 {
				state = "failed"
			}
			if err := updateJob(cfg, id, state, fields); err != nil {
				return "", err
			}
			if len(progress.Tests.Failures) > 0 {
				if err := setFailures(cfg, id, progress.Tests.Failures); err != nil {
					return "", err
				}
			}
			return state, nil
		}
		if time.Since(lastWrite) > 5*time.Second {
			if err := updateJob(cfg, id, "", progress.fields()); err != nil {
				return "", err
			}
			lastWrite = time.Now()
		}
		if time.Since(lastGrowth) > idle {
			fields := progress.fields()
			fields["message"] = "the log stayed silent; the process may have stopped"
			return "failed", updateJob(cfg, id, "failed", fields)
		}
		select {
		case <-stop:
			return "running", updateJob(cfg, id, "", progress.fields())
		case <-time.After(2 * time.Second):
		}
	}
}

func updateJob(cfg *BrokerConfig, id, finish string, fields map[string]string) error {
	args := []string{"update", id}
	if finish != "" {
		args = []string{"finish", id, finish}
	}
	for k, v := range fields {
		if v == "" {
			continue
		}
		v = strings.Map(func(r rune) rune {
			if r < 32 {
				return ' '
			}
			return r
		}, v)
		if len(v) > 200 {
			v = v[:200]
		}
		args = append(args, k+"="+v)
	}
	return jobCommand(cfg, args)
}

func ueEnabled(cfg *BrokerConfig) bool {
	_, ok := cfg.Modules["ue"]
	return ok
}

// ---- detection for the setup agent ----

type ueProject struct {
	Project   string            `json:"project_file"`
	Engine    string            `json:"engine_association,omitempty"`
	EngineDir string            `json:"engine_dir,omitempty"`
	Settings  map[string]string `json:"packaging,omitempty"`
	Staged    []string          `json:"staged,omitempty"`
	Cooked    []string          `json:"cooked,omitempty"`
	Logs      []string          `json:"logs,omitempty"`
	Outputs   []BrokerOutput    `json:"suggested_outputs"`
}

var ueSetting = regexp.MustCompile(`^\s*(bUseIoStore|bUseZenStore|bGenerateChunks|UsePakFile|bCompressed)\s*=\s*(\S+)`)

func subdirs(path string) []string {
	entries, err := os.ReadDir(path)
	if err != nil {
		return nil
	}
	var names []string
	for _, e := range entries {
		if e.IsDir() {
			names = append(names, e.Name())
		}
	}
	return names
}

func engineDir(association string) string {
	if association == "" {
		return ""
	}
	if k, err := registry.OpenKey(registry.LOCAL_MACHINE, `SOFTWARE\EpicGames\Unreal Engine\`+association, registry.QUERY_VALUE); err == nil {
		defer k.Close()
		if v, _, err := k.GetStringValue("InstalledDirectory"); err == nil {
			return v
		}
	}
	if k, err := registry.OpenKey(registry.CURRENT_USER, `Software\Epic Games\Unreal Engine\Builds`, registry.QUERY_VALUE); err == nil {
		defer k.Close()
		if v, _, err := k.GetStringValue(association); err == nil {
			return filepath.FromSlash(v)
		}
	}
	return ""
}

func outputName(s string) string {
	b := []byte(strings.ToLower(s))
	for i, c := range b {
		if !(c >= 'a' && c <= 'z' || c >= '0' && c <= '9' || c == '-' || c == '_' || c == '.') {
			b[i] = '-'
		}
	}
	name := strings.Trim(string(b), "-.")
	if len(name) > 56 {
		name = name[:56]
	}
	return name
}

// detectUnreal lists projects below root (three levels) and suggests outputs
// for every staged and cooked platform folder that exists.
func detectUnreal(root string) ([]ueProject, error) {
	var found []ueProject
	var walk func(dir string, depth int) error
	walk = func(dir string, depth int) error {
		entries, err := os.ReadDir(dir)
		if err != nil {
			return nil
		}
		for _, e := range entries {
			name := e.Name()
			if !e.IsDir() && strings.EqualFold(filepath.Ext(name), ".uproject") {
				found = append(found, inspectUnreal(filepath.Join(dir, name)))
			}
		}
		if depth == 0 {
			return nil
		}
		for _, e := range entries {
			if e.IsDir() && !strings.HasPrefix(e.Name(), ".") && !strings.EqualFold(e.Name(), "Engine") &&
				!strings.EqualFold(e.Name(), "Saved") && !strings.EqualFold(e.Name(), "Intermediate") && e.Type()&os.ModeSymlink == 0 {
				if err := walk(filepath.Join(dir, e.Name()), depth-1); err != nil {
					return err
				}
			}
		}
		return nil
	}
	if err := walk(root, 3); err != nil {
		return nil, err
	}
	return found, nil
}

func inspectUnreal(file string) ueProject {
	dir := filepath.Dir(file)
	p := ueProject{Project: file, Settings: map[string]string{}, Outputs: []BrokerOutput{}}
	if b, err := os.ReadFile(file); err == nil {
		var meta struct {
			EngineAssociation string
		}
		if json.Unmarshal(bytes.TrimPrefix(b, []byte("\xef\xbb\xbf")), &meta) == nil {
			p.Engine = meta.EngineAssociation
			p.EngineDir = engineDir(meta.EngineAssociation)
		}
	}
	if f, err := os.Open(filepath.Join(dir, "Config", "DefaultGame.ini")); err == nil {
		scanner := bufio.NewScanner(f)
		for scanner.Scan() {
			if m := ueSetting.FindStringSubmatch(scanner.Text()); m != nil {
				p.Settings[m[1]] = m[2]
			}
		}
		f.Close()
	}
	base := outputName(strings.TrimSuffix(filepath.Base(file), filepath.Ext(file)))
	// Sources: the project's checkout, and the engine's when it is one.
	sources := []BrokerSourceRef{{Name: "project", Repo: dir}}
	engineRoot := p.EngineDir
	if engineRoot != "" {
		if _, err := os.Stat(filepath.Join(engineRoot, ".git")); err == nil {
			sources = append(sources, BrokerSourceRef{Name: "engine", Repo: engineRoot})
		}
	}
	for _, platform := range subdirs(filepath.Join(dir, "Saved", "StagedBuilds")) {
		p.Staged = append(p.Staged, platform)
		p.Outputs = append(p.Outputs, BrokerOutput{Name: base + "-" + outputName(platform) + "-build", Kind: "build",
			Path: filepath.Join(dir, "Saved", "StagedBuilds", platform), Average: 1024 * 1024, Storage: "store", Sources: sources})
	}
	for _, platform := range subdirs(filepath.Join(dir, "Saved", "Cooked")) {
		p.Cooked = append(p.Cooked, platform)
		p.Outputs = append(p.Outputs, BrokerOutput{Name: base + "-" + outputName(platform) + "-cooked", Kind: "cooked",
			Path: filepath.Join(dir, "Saved", "Cooked", platform), Average: 256 * 1024, Storage: "store", Sources: sources})
	}
	if _, err := os.Stat(filepath.Join(dir, "Binaries")); err == nil {
		p.Outputs = append(p.Outputs, BrokerOutput{Name: base + "-binaries", Kind: "binaries", Path: dir,
			Include: []string{"Binaries/**", "Plugins/*/Binaries/**", "Plugins/*/*/Binaries/**"}, Average: 1024 * 1024, Storage: "store", Sources: sources})
	}
	if len(sources) > 1 {
		if _, err := os.Stat(filepath.Join(engineRoot, "Engine", "Binaries")); err == nil {
			p.Outputs = append(p.Outputs, BrokerOutput{Name: "engine-binaries", Kind: "binaries", Path: engineRoot,
				Include: []string{"Engine/Binaries/**", "Engine/Plugins/**/Binaries/**"}, Average: 1024 * 1024, Storage: "store",
				Sources: []BrokerSourceRef{{Name: "engine", Repo: engineRoot}}})
		}
	}
	if logs, err := filepath.Glob(filepath.Join(dir, "Saved", "Logs", "*.log")); err == nil {
		p.Logs = logs
	}
	return p
}

// ueCommandLine handles "broker-ue CONFIG detect ROOT" and
// "broker-ue CONFIG follow JOB LOG [idle=MINUTES] [publish=OUTPUT]".
func ueCommandLine(cfg *BrokerConfig, args []string) error {
	if !ueEnabled(cfg) {
		return errors.New(`the ue module is off; add "modules": {"ue": {}} to the broker configuration`)
	}
	switch {
	case len(args) == 2 && args[0] == "detect":
		projects, err := detectUnreal(args[1])
		if err != nil {
			return err
		}
		if projects == nil {
			projects = []ueProject{}
		}
		printJSON(map[string]any{"projects": projects,
			"note": "Suggestions only: review names, kinds, paths, includes, parts and sources before adding outputs to the configuration. A project that cooks into Zen (packaging bUseZenStore) needs a zen source on its cooked output."})
		return nil
	case len(args) >= 3 && args[0] == "follow":
		options, err := keyValues(args[3:])
		if err != nil {
			return err
		}
		idle := 60 * time.Minute
		if v, ok := options["idle"]; ok {
			minutes, err := strconv.Atoi(v)
			if err != nil || minutes < 1 || minutes > 24*60 {
				return errors.New("idle is 1..1440 minutes")
			}
			idle = time.Duration(minutes) * time.Minute
		}
		// The branch is read when the job is followed, before a later checkout
		// could change it; "branch=" names it outright.
		labels := map[string]string{"job": args[1]}
		output, publish := options["publish"]
		if publish {
			o, err := cfg.output(output)
			if err != nil {
				return err
			}
			s, all := sourceFor(o, options)
			for k, v := range sourceLabels(o, all) {
				labels[k] = v
			}
			_ = updateJob(cfg, args[1], "", map[string]string{"branch": s.Branch, "output": output})
		}
		state, err := followLog(cfg, args[1], args[2], idle, nil)
		if err != nil {
			return err
		}
		fmt.Println(state)
		if publish && state == "succeeded" {
			result, err := publishOutputLog(cfg, output, labels, os.Stderr)
			if err != nil {
				return fmt.Errorf("publish after the job: %w", err)
			}
			printJSON(result)
		}
		if state != "succeeded" {
			return errors.New("the job did not succeed")
		}
		return nil
	}
	return errors.New(brokerUsage)
}

// mirrorZen refills a zen output's broker-owned folder from its oplog. The
// files are decompressed, so the folder holds the loose cooked files a cook
// without Zen would write.
func mirrorZen(o *BrokerOutput, log io.Writer) error {
	if err := os.MkdirAll(o.Path, 0700); err != nil {
		return err
	}
	marker := filepath.Join(o.Path, ".hgs-broker-zen")
	entries, err := os.ReadDir(o.Path)
	if err != nil {
		return err
	}
	if len(entries) > 0 {
		if _, err := os.Stat(marker); err != nil {
			return fmt.Errorf("output %s: the zen mirror folder is not empty and was not made by the broker; give it an empty folder", o.Name)
		}
		for _, e := range entries {
			if err := os.RemoveAll(filepath.Join(o.Path, e.Name())); err != nil {
				return err
			}
		}
	}
	args := []string{"oplog", "mirror", o.Zen.Project, o.Zen.Oplog, o.Path, "--decompress"}
	if o.Zen.Host != "" {
		args = append(args, "--hosturl", o.Zen.Host)
	}
	cmd := exec.Command(o.Zen.Exe, args...)
	var output bytes.Buffer
	cmd.Stdout, cmd.Stderr = &output, &output
	if log != nil {
		fmt.Fprintf(log, "mirroring zen oplog %s/%s\n", o.Zen.Project, o.Zen.Oplog)
	}
	if err := cmd.Run(); err != nil {
		tail := output.String()
		if len(tail) > 2000 {
			tail = tail[len(tail)-2000:]
		}
		return fmt.Errorf("zen oplog mirror failed: %v: %s", err, strings.TrimSpace(tail))
	}
	if err := os.WriteFile(marker, []byte("This folder is refilled from Zen by the broker before each publication.\n"), 0600); err != nil {
		return err
	}
	// The marker is the broker's own; it is never published.
	o.Exclude = appendOnce(o.Exclude, ".hgs-broker-zen")
	return nil
}

func appendOnce(list []string, value string) []string {
	for _, v := range list {
		if v == value {
			return list
		}
	}
	return append(list, value)
}
