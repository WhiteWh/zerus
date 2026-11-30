// Broker faces for people: a terminal view of the status (once or watching)
// and a local web page. Both read the broker through the client's own pinned
// connection; the web page listens only on this computer's loopback.
package main

import (
	"context"
	"fmt"
	"io"
	"os"
	"os/signal"
	"sort"
	"strings"
	"time"
)

type viewOutput struct {
	Name        string             `json:"name"`
	Manage      bool               `json:"manage"`
	Kind        string             `json:"kind"`
	Sources     []string           `json:"sources"`
	Parts       []string           `json:"parts"`
	Generations []BrokerGeneration `json:"generations"`
}

type viewStatus struct {
	Outputs    []viewOutput    `json:"outputs"`
	Jobs       []BrokerJob     `json:"jobs"`
	Devices    []DeviceState   `json:"devices"`
	Groups     []string        `json:"device_groups"`
	StoreBytes int64           `json:"store_bytes"`
	StoreLimit float64         `json:"store_limit_gb"`
	Requests   []AccessRequest `json:"access_requests"`
}

type kindGroup struct {
	Kind    string       `json:"kind"`
	Title   string       `json:"title"`
	Outputs []viewOutput `json:"outputs"`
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
