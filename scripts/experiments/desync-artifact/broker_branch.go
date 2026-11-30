// Which source a generation was built from: branch, commit and whether the
// checkout had local changes. Generations are kept per branch, so a build of
// another branch never pushes the main branch's output out.
package main

import (
	"bytes"
	"context"
	"os/exec"
	"strings"
	"time"
)

// BrokerSource is the checkout an output was built from.
type BrokerSource struct {
	Branch string `json:"branch"`
	Commit string `json:"commit,omitempty"`
	Dirty  bool   `json:"dirty,omitempty"`
}

const unknownBranch = "unknown"

func gitOutput(dir string, args ...string) (string, bool) {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, "git", append([]string{"-C", dir}, args...)...)
	var out bytes.Buffer
	cmd.Stdout = &out
	if cmd.Run() != nil {
		return "", false
	}
	return strings.TrimSpace(out.String()), true
}

// detectSource reads branch and commit of the git checkout holding dir. A
// detached checkout reports "detached"; no checkout reports "unknown".
func detectSource(dir string) BrokerSource {
	commit, ok := gitOutput(dir, "rev-parse", "HEAD")
	if !ok || !validHex(commit, 20) {
		return BrokerSource{Branch: unknownBranch}
	}
	s := BrokerSource{Commit: commit, Branch: "detached"}
	if branch, ok := gitOutput(dir, "symbolic-ref", "--quiet", "--short", "HEAD"); ok && branch != "" {
		s.Branch = branch
	}
	if status, ok := gitOutput(dir, "status", "--porcelain", "--untracked-files=no"); ok && status != "" {
		s.Dirty = true
	}
	return s
}

// sourceFor decides a publication's sources: explicit labels (a CI step or
// a job that knows its branch) win over each checkout's current state. The
// primary source takes "branch" and "commit"; another one "NAME.branch" and
// "NAME.commit".
func sourceFor(o *BrokerOutput, labels map[string]string) (BrokerSource, map[string]BrokerSource) {
	all := map[string]BrokerSource{}
	var primary BrokerSource
	for i, ref := range o.sourceRefs() {
		s := detectSource(ref.Repo)
		prefix := ref.Name + "."
		if i == 0 {
			prefix = ""
		}
		if b := labels[prefix+"branch"]; b != "" {
			if b != s.Branch {
				s.Commit, s.Dirty = "", false
			}
			s.Branch = b
		}
		if c := labels[prefix+"commit"]; c != "" {
			s.Commit = c
		}
		if i == 0 {
			primary = s
		}
		all[ref.Name] = s
	}
	return primary, all
}

// sourceLabels turns detected sources into labels a later publication reads.
func sourceLabels(o *BrokerOutput, all map[string]BrokerSource) map[string]string {
	labels := map[string]string{}
	for i, ref := range o.sourceRefs() {
		s := all[ref.Name]
		prefix := ref.Name + "."
		if i == 0 {
			prefix = ""
		}
		labels[prefix+"branch"] = s.Branch
		if s.Commit != "" {
			labels[prefix+"commit"] = s.Commit
		}
	}
	return labels
}

func branchOf(g BrokerGeneration) string {
	if g.Source.Branch == "" {
		return unknownBranch
	}
	return g.Source.Branch
}
