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

type viewStatus struct {
	Outputs []struct {
		Name        string             `json:"name"`
		Parts       []string           `json:"parts"`
		Generations []BrokerGeneration `json:"generations"`
	} `json:"outputs"`
	Jobs       []BrokerJob `json:"jobs"`
	StoreBytes int64       `json:"store_bytes"`
	StoreLimit float64     `json:"store_limit_gb"`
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

func renderStatus(w io.Writer, s viewStatus) {
	fmt.Fprintf(w, "Outputs\n")
	if len(s.Outputs) == 0 {
		fmt.Fprintf(w, "  none readable\n")
	}
	for _, o := range s.Outputs {
		if len(o.Generations) == 0 {
			fmt.Fprintf(w, "  %-32s not published yet\n", o.Name)
			continue
		}
		g := o.Generations[0]
		fmt.Fprintf(w, "  %-32s %s  %d files  %s  %s", o.Name, generationTime(g.ID), g.Files, humanBytes(g.Bytes), g.State)
		if g.StaleReason != "" {
			fmt.Fprintf(w, " (%s)", g.StaleReason)
		}
		fmt.Fprintln(w)
		var parts []string
		for name := range g.Parts {
			parts = append(parts, name)
		}
		sort.Strings(parts)
		for _, name := range parts {
			p := g.Parts[name]
			fmt.Fprintf(w, "    part %-27s %d files  %s\n", name, p.Files, humanBytes(p.Bytes))
		}
		if len(g.Labels) > 0 {
			var labels []string
			for k, v := range g.Labels {
				labels = append(labels, k+"="+v)
			}
			sort.Strings(labels)
			fmt.Fprintf(w, "    %s\n", strings.Join(labels, "  "))
		}
	}
	if s.StoreBytes > 0 {
		fmt.Fprintf(w, "  chunk store %s", humanBytes(s.StoreBytes))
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
		for _, k := range []string{"stage", "part", "progress", "cooked", "total", "exit_code", "message"} {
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
}).Parse(`<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="refresh" content="5"><title>Broker status</title>
<style>
:root{color-scheme:light dark;--line:#8884;--muted:#888}
body{font:14px/1.45 system-ui,sans-serif;margin:24px;max-width:1100px}
h1{font-size:20px;margin:0 0 4px}h2{font-size:15px;margin:28px 0 8px}
.muted{color:var(--muted)}table{border-collapse:collapse;width:100%}
td,th{text-align:left;padding:6px 10px;border-bottom:1px solid var(--line);vertical-align:top}
th{font-weight:600}.ready{color:#2a7}.stale,.failed{color:#c43}.running{color:#a70}.succeeded{color:#2a7}
.bar{height:6px;background:var(--line);border-radius:3px;min-width:120px}.bar>i{display:block;height:6px;background:#2a7;border-radius:3px}
code{font:12px ui-monospace,monospace;background:var(--line);padding:2px 5px;border-radius:4px}
</style></head><body>
<h1>Broker status</h1><div class="muted">Updated {{.Now}}; refreshes every 5 seconds.{{if .Error}} Broker unavailable: {{.Error}}{{end}}</div>
<h2>Outputs</h2>
<table><tr><th>Output</th><th>Latest generation</th><th>Files</th><th>Size</th><th>State</th><th>Parts</th></tr>
{{range .Status.Outputs}}<tr><td>{{.Name}}</td>
{{if .Generations}}{{with index .Generations 0}}<td>{{when .ID}} <span class="muted">{{.ID}}</span>{{range $k, $v := .Labels}}<br><span class="muted">{{$k}}={{$v}}</span>{{end}}</td><td>{{.Files}}</td><td>{{bytes .Bytes}}</td>
<td class="{{.State}}">{{.State}}{{if .StaleReason}}: {{.StaleReason}}{{end}}</td>
<td>{{range $k, $v := .Parts}}{{$k}}: {{$v.Files}} files, {{bytes $v.Bytes}}<br>{{end}}</td>{{end}}
{{else}}<td colspan="5" class="muted">not published yet</td>{{end}}</tr>
{{else}}<tr><td colspan="6" class="muted">No readable outputs.</td></tr>{{end}}
</table>
{{if .Status.StoreBytes}}<p class="muted">Chunk store {{bytes .Status.StoreBytes}}{{if .Status.StoreLimit}} of {{.Status.StoreLimit}} GB{{end}}; earlier generations stay fetchable while new builds run.</p>{{end}}
<h2>Jobs</h2>
<table><tr><th>Job</th><th>State</th><th>Stage</th><th>Progress</th><th>Details</th><th>Updated</th></tr>
{{range .Status.Jobs}}<tr><td>{{.Name}}</td><td class="{{.State}}">{{.State}}</td><td>{{index .Fields "stage"}} {{index .Fields "part"}}</td>
<td>{{with progress .}}<div class="bar"><i style="width:{{.}}%"></i></div>{{.}}%{{end}}</td>
<td class="muted">{{with index .Fields "cooked"}}cooked {{.}} {{end}}{{with index .Fields "total"}}of {{.}} {{end}}{{with index .Fields "exit_code"}}exit {{.}} {{end}}{{index .Fields "message"}}</td>
<td class="muted">{{.Updated}}</td></tr>
{{else}}<tr><td colspan="6" class="muted">No jobs.</td></tr>{{end}}
</table>
<h2>Fetch</h2><p>Pull an output into a folder: <code>hgs-executor broker-pull PULLCONFIG</code>. Only missing and changed data travels.</p>
</body></html>`))

// serveView serves the status page on a loopback address of this computer.
func serveView(client *brokerClient, address string) error {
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
		data := map[string]any{"Status": s, "Now": time.Now().Format("15:04:05")}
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
