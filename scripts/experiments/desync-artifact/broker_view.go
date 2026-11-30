// Broker faces for people: a terminal view of the status (once or watching)
// and a local web page. Both read the broker through the client's own pinned
// connection; the web page listens only on this computer's loopback.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"html/template"
	"io"
	"net"
	"net/http"
	"os"
	"os/signal"
	"sort"
	"strings"
	"time"
)

type viewOutput struct {
	Name        string             `json:"name"`
	Kind        string             `json:"kind"`
	Sources     []string           `json:"sources"`
	Parts       []string           `json:"parts"`
	Generations []BrokerGeneration `json:"generations"`
}

type viewStatus struct {
	Outputs    []viewOutput `json:"outputs"`
	Jobs       []BrokerJob  `json:"jobs"`
	StoreBytes int64        `json:"store_bytes"`
	StoreLimit float64      `json:"store_limit_gb"`
}

type kindGroup struct {
	Kind, Title string
	Outputs     []viewOutput
}

// groups orders outputs by kind: builds, binaries, cooked content, other.
func groups(s viewStatus) []kindGroup {
	var list []kindGroup
	for _, kind := range brokerKindOrder {
		g := kindGroup{Kind: kind, Title: brokerKinds[kind]}
		for _, o := range s.Outputs {
			k := o.Kind
			if _, ok := brokerKinds[k]; !ok {
				k = "other"
			}
			if k == kind {
				g.Outputs = append(g.Outputs, o)
			}
		}
		if len(g.Outputs) > 0 {
			list = append(list, g)
		}
	}
	return list
}

type builtFrom struct {
	Name, Branch, Commit string
	Dirty                bool
}

// builtFromOf lists a generation's sources in the output's order.
func builtFromOf(o viewOutput, g BrokerGeneration) []builtFrom {
	names := o.Sources
	if len(names) == 0 {
		names = []string{"source"}
	}
	var list []builtFrom
	for i, name := range names {
		s, ok := g.Sources[name]
		if !ok && i == 0 {
			s = g.Source
		}
		if s.Branch == "" {
			s.Branch = unknownBranch
		}
		label := name
		if len(names) == 1 {
			label = ""
		}
		list = append(list, builtFrom{Name: label, Branch: s.Branch, Commit: shortCommit(s.Commit), Dirty: s.Dirty})
	}
	return list
}

func shortCommit(c string) string {
	if len(c) > 10 {
		return c[:10]
	}
	return c
}

func builtFromText(list []builtFrom) string {
	var parts []string
	for _, b := range list {
		text := "branch " + b.Branch
		if b.Name != "" {
			text = b.Name + " " + b.Branch
		}
		if b.Commit != "" {
			text += " @" + b.Commit
		}
		if b.Dirty {
			text += " +local changes"
		}
		parts = append(parts, text)
	}
	return strings.Join(parts, ", ")
}

func renderStatus(w io.Writer, s viewStatus) {
	if len(s.Outputs) == 0 {
		fmt.Fprintf(w, "Outputs\n  none readable\n")
	}
	for _, group := range groups(s) {
		fmt.Fprintf(w, "%s\n", group.Title)
		for _, o := range group.Outputs {
			if len(o.Generations) == 0 {
				fmt.Fprintf(w, "  %-32s not published yet\n", o.Name)
				continue
			}
			fmt.Fprintf(w, "  %s\n", o.Name)
			for _, g := range o.Generations {
				fmt.Fprintf(w, "    %s  %s  %d files  %s  %s", builtFromText(builtFromOf(o, g)), generationTime(g.ID), g.Files, humanBytes(g.Bytes), g.State)
				if g.StaleReason != "" {
					fmt.Fprintf(w, " (%s)", g.StaleReason)
				}
				fmt.Fprintln(w)
			}
			g := o.Generations[0]
			var parts []string
			for name := range g.Parts {
				parts = append(parts, name)
			}
			sort.Strings(parts)
			for _, name := range parts {
				p := g.Parts[name]
				fmt.Fprintf(w, "    part %-27s %d files  %s\n", name, p.Files, humanBytes(p.Bytes))
			}
		}
		fmt.Fprintln(w)
	}
	if s.StoreBytes > 0 {
		fmt.Fprintf(w, "Chunk store %s", humanBytes(s.StoreBytes))
		if s.StoreLimit > 0 {
			fmt.Fprintf(w, " of %.0f GB", s.StoreLimit)
		}
		fmt.Fprintln(w)
	}
	fmt.Fprintf(w, "\nJobs\n")
	if len(s.Jobs) == 0 {
		fmt.Fprintf(w, "  none\n")
	}
	for i, j := range s.Jobs {
		if i >= 15 {
			break
		}
		line := fmt.Sprintf("  %-20s %-10s", j.Name, j.State)
		for _, k := range []string{"output", "branch", "stage", "part", "progress", "cooked", "total", "exit_code", "message"} {
			if v := j.Fields[k]; v != "" {
				if k == "progress" {
					v += "%"
				}
				line += "  " + k + " " + v
			}
		}
		fmt.Fprintf(w, "%s  (%s)\n", line, strings.Replace(j.Updated, "T", " ", 1))
	}
}

func fetchStatus(client *brokerClient) (viewStatus, error) {
	var s viewStatus
	err := client.getJSON("/broker/v1/status", &s)
	return s, err
}

// watchStatus redraws the terminal every interval until interrupted.
func watchStatus(client *brokerClient, interval time.Duration) error {
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	for {
		s, err := fetchStatus(client)
		fmt.Print("\x1b[H\x1b[2J")
		fmt.Printf("Broker status  %s  (Ctrl+C to stop)\n\n", time.Now().Format("15:04:05"))
		if err != nil {
			fmt.Println("unavailable:", err)
		} else {
			renderStatus(os.Stdout, s)
		}
		select {
		case <-ctx.Done():
			return nil
		case <-time.After(interval):
		}
	}
}

var statusPage = template.Must(template.New("status").Funcs(template.FuncMap{
	"bytes": humanBytes, "when": generationTime,
	"progress": func(j BrokerJob) string { return j.Fields["progress"] },
	"branch":   branchOf,
	"built":    builtFromOf,
	"source": func(label string) bool {
		return label == "branch" || label == "commit" || strings.HasSuffix(label, ".branch") || strings.HasSuffix(label, ".commit")
	},
	"short": func(commit string) string {
		if len(commit) > 10 {
			return commit[:10]
		}
		return commit
	},
}).Parse(`<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="refresh" content="15"><title>Broker status</title>
<style>
:root{color-scheme:light dark;--line:#8884;--muted:#888}
body{font:14px/1.45 system-ui,sans-serif;margin:24px;max-width:1100px}
h1{font-size:20px;margin:0 0 4px}h2{font-size:15px;margin:28px 0 8px}
.muted{color:var(--muted)}table{border-collapse:collapse;width:100%}
td,th{text-align:left;padding:6px 10px;border-bottom:1px solid var(--line);vertical-align:top}
th{font-weight:600}.ready{color:#2a7}.stale,.failed{color:#c43}.running{color:#a70}.succeeded{color:#2a7}
.bar{height:6px;background:var(--line);border-radius:3px;min-width:120px}.bar>i{display:block;height:6px;background:#2a7;border-radius:3px}
code{font:12px ui-monospace,monospace;background:var(--line);padding:2px 5px;border-radius:4px}
.branch{font-weight:600}
footer{margin-top:36px;padding-top:8px;border-top:2px solid var(--line)}h3{font-size:14px;margin:18px 0 6px}
pre{font:12px/1.4 ui-monospace,monospace;background:var(--line);padding:10px 12px;border-radius:6px;overflow:auto}
details{margin:6px 0}summary{cursor:pointer}.kv td:first-child{color:var(--muted);width:160px}
</style></head><body>
<h1>Broker status</h1><div class="muted">Updated {{.Now}}; refreshes every 15 seconds.{{if .Error}} Broker unavailable: {{.Error}}{{end}}</div>
{{if not .Status.Outputs}}<h2>Outputs</h2><p class="muted">No readable outputs.</p>{{end}}
{{range $group := .Groups}}<h2>{{$group.Title}}</h2>
<table><tr><th>Output</th><th>Built from</th><th>Published</th><th>Files</th><th>Size</th><th>State</th><th>Parts</th></tr>
{{range $o := $group.Outputs}}{{range $i, $g := $o.Generations}}<tr><td>{{if eq $i 0}}<b>{{$o.Name}}</b>{{end}}</td>
<td>{{range built $o $g}}<div>{{if .Name}}<span class="muted">{{.Name}}</span> {{end}}<span class="branch">{{.Branch}}</span>{{if .Commit}} <code>{{.Commit}}</code>{{end}}{{if .Dirty}} <span class="muted">with local changes</span>{{end}}</div>{{end}}</td>
<td>{{when $g.ID}}{{range $k, $v := $g.Labels}}{{if not (source $k)}}<br><span class="muted">{{$k}}={{$v}}</span>{{end}}{{end}}</td><td>{{$g.Files}}</td><td>{{bytes $g.Bytes}}</td>
<td class="{{$g.State}}">{{$g.State}}{{if $g.StaleReason}}: {{$g.StaleReason}}{{end}}</td>
<td>{{range $k, $v := $g.Parts}}{{$k}}: {{$v.Files}} files, {{bytes $v.Bytes}}<br>{{end}}</td></tr>
{{else}}<tr><td><b>{{$o.Name}}</b></td><td colspan="6" class="muted">not published yet</td></tr>{{end}}{{end}}
</table>{{end}}
{{if .Status.StoreBytes}}<p class="muted">Chunk store {{bytes .Status.StoreBytes}}{{if .Status.StoreLimit}} of {{.Status.StoreLimit}} GB{{end}}; earlier generations stay fetchable while new builds run.</p>{{end}}
<h2>Jobs</h2>
<table><tr><th>Job</th><th>Branch</th><th>State</th><th>Stage</th><th>Progress</th><th>Details</th><th>Updated</th></tr>
{{range .Status.Jobs}}<tr><td>{{.Name}}</td><td class="branch">{{index .Fields "branch"}}</td><td class="{{.State}}">{{.State}}</td><td>{{index .Fields "stage"}} {{index .Fields "part"}}</td>
<td>{{with progress .}}<div class="bar"><i style="width:{{.}}%"></i></div>{{.}}%{{end}}</td>
<td class="muted">{{with index .Fields "cooked"}}cooked {{.}} {{end}}{{with index .Fields "total"}}of {{.}} {{end}}{{with index .Fields "exit_code"}}exit {{.}} {{end}}{{index .Fields "message"}}</td>
<td class="muted">{{.Updated}}</td></tr>
{{else}}<tr><td colspan="7" class="muted">No jobs.</td></tr>{{end}}
</table>
<footer>
<h2>How to fetch</h2>
<p>Only missing and changed data travels: files you already have are kept, changed ones arrive as deltas, and an interrupted fetch resumes.</p>
<h3>1. Access, once per computer</h3>
<ol>
<li>Get <code>hgs-executor.exe</code>: it is in every Zerus release (<code>zerus-windows-x86_64.zip</code>, beside <code>hgs.exe</code>) and as the standalone <code>hgs-executor-windows-x86_64.zip</code>. Nothing else is installed.</li>
<li>Create your key: put <code>{}</code> into <code>C:\BrokerClient\identity-init.json</code> and run <code>hgs-executor identity-init C:\BrokerClient\identity-init.json</code>. The private key stays in <code>C:\BrokerClient\identity</code>.</li>
<li>Send the <code>fingerprint</code> from <code>C:\BrokerClient\identity\public.json</code> to the broker's operator, who runs <code>hgs-executor broker-access CONFIG add YOUR-NAME FINGERPRINT</code>.</li>
<li>Your computer must reach the broker's address over the network you share (LAN, Nebula, Firezone or Tailscale).</li>
</ol>
<h3>2. Broker</h3>
<table class="kv">
<tr><td>Address</td><td><code>{{.Endpoint}}</code></td></tr>
<tr><td>Broker fingerprint</td><td><code>{{.Fingerprint}}</code> <span class="muted">(compare it with what the operator tells you)</span></td></tr>
</table>
<h3>3. Fetch</h3>
<p>Save one of these as <code>pull.json</code>, change <code>destination</code> and <code>state</code> to your folders (the state folder lies outside the destination), then run:</p>
<pre>hgs-executor broker-pull pull.json</pre>
{{range .Pulls}}<details{{if .Open}} open{{end}}><summary>{{.Kind}}: <b>{{.Output}}</b>, <span class="branch">{{.Built}}</span> <span class="muted">{{.When}}</span></summary>
<pre>{{.JSON}}</pre></details>
{{else}}<p class="muted">Nothing is published yet.</p>{{end}}
<p>Options: <code>"parts": ["NAME"]</code> fetches named parts only; <code>"branch"</code> picks the newest generation of that branch (leave it out for the newest of any branch); <code>"generation": "ID"</code> pins one; <code>"remove_extra": true</code> deletes local files the generation does not have; <code>"parallel"</code> sets the number of streams (4).</p>
<p>See what is there: <code>hgs-executor broker-status pull.json watch</code> in a terminal, or this page: <code>hgs-executor broker-web pull.json</code>.</p>
</footer>
</body></html>`))

type pullExample struct {
	Kind, Output, Built, When, JSON string
	Open                            bool
}

// pullExamples gives a ready pull configuration for the newest generation of
// every output and branch, kinds in order, with this client's connection.
func pullExamples(cfg *BrokerPullConfig, s viewStatus) []pullExample {
	var list []pullExample
	for _, group := range groups(s) {
		for _, o := range group.Outputs {
			seen := map[string]bool{}
			for _, g := range o.Generations {
				branch := branchOf(g)
				if seen[branch] || g.State != "ready" {
					continue
				}
				seen[branch] = true
				example := map[string]any{
					"identity": `C:\BrokerClient\identity`, "endpoint": cfg.Endpoint, "broker_fingerprint": cfg.Broker,
					"output": o.Name, "branch": branch, "parts": []string{},
					"destination": `D:\Pulled\` + o.Name, "state": `D:\Pulled\.state-` + o.Name,
				}
				b, _ := json.MarshalIndent(example, "", "  ")
				list = append(list, pullExample{Kind: group.Title, Output: o.Name, Built: builtFromText(builtFromOf(o, g)), When: generationTime(g.ID),
					JSON: string(b), Open: len(list) == 0})
			}
		}
	}
	return list
}

// serveView serves the status page on a loopback address of this computer.
func serveView(client *brokerClient, cfg *BrokerPullConfig, address string) error {
	host, _, err := net.SplitHostPort(address)
	if err != nil || !net.ParseIP(host).IsLoopback() {
		return errors.New("the web view listens only on a loopback address, e.g. 127.0.0.1:7451")
	}
	listener, err := net.Listen("tcp", address)
	if err != nil {
		return err
	}
	fmt.Fprintln(os.Stderr, "broker view on http://"+listener.Addr().String()+"/ (Ctrl+C to stop)")
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet || (r.URL.Path != "/" && r.URL.Path != "/status.json") {
			http.NotFound(w, r)
			return
		}
		// Only this computer's own page: refuse other Host headers (DNS rebinding).
		if h, _, _ := net.SplitHostPort(r.Host); !net.ParseIP(h).IsLoopback() {
			http.Error(w, "forbidden", http.StatusForbidden)
			return
		}
		s, err := fetchStatus(client)
		if r.URL.Path == "/status.json" {
			if err != nil {
				http.Error(w, err.Error(), http.StatusBadGateway)
				return
			}
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(s)
			return
		}
		data := map[string]any{"Status": s, "Now": time.Now().Format("15:04:05"), "Endpoint": cfg.Endpoint, "Fingerprint": cfg.Broker,
			"Pulls": pullExamples(cfg, s), "Groups": groups(s)}
		if err != nil {
			data["Error"] = err.Error()
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'")
		_ = statusPage.Execute(w, data)
	})
	server := &http.Server{Handler: handler, ReadHeaderTimeout: 5 * time.Second}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	go func() { <-ctx.Done(); server.Close() }()
	if err := server.Serve(listener); err != nil && !errors.Is(err, http.ErrServerClosed) {
		return err
	}
	return nil
}

func humanBytes(n int64) string {
	units := []string{"B", "KiB", "MiB", "GiB", "TiB"}
	f := float64(n)
	i := 0
	for f >= 1024 && i < len(units)-1 {
		f /= 1024
		i++
	}
	if i == 0 {
		return fmt.Sprintf("%d B", n)
	}
	return fmt.Sprintf("%.1f %s", f, units[i])
}

// generationTime reads the local publication time from a generation ID.
func generationTime(id string) string {
	if len(id) < 16 {
		return ""
	}
	var ns int64
	if _, err := fmt.Sscanf(id[:16], "%x", &ns); err != nil {
		return ""
	}
	return time.Unix(0, ns).Local().Format("2006-01-02 15:04")
}
