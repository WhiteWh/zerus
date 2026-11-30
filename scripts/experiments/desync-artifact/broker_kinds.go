// What an output holds, which files of its folder it publishes, and which
// checkouts it was built from. A broker serves three kinds for people:
// builds made on the computer, compiled binaries of a project and its engine,
// and cooked content for making a build.
package main

import (
	"errors"
	"fmt"
	"path"
	"strings"
)

var brokerKinds = map[string]string{
	"build":    "Builds",
	"binaries": "Binaries",
	"cooked":   "Cooked content",
	"other":    "Other",
}

// brokerKindOrder is the order faces list the kinds in.
var brokerKindOrder = []string{"build", "binaries", "cooked", "other"}

// BrokerSourceRef names one checkout an output is built from, e.g. "project"
// and "engine" for compiled binaries.
type BrokerSourceRef struct {
	Name string `json:"name"`
	Repo string `json:"repo"`
}

func validateKinds(o *BrokerOutput) error {
	if o.Kind == "" {
		o.Kind = "other"
	}
	if _, ok := brokerKinds[o.Kind]; !ok {
		return fmt.Errorf("output %s: kind is build, binaries, cooked or other", o.Name)
	}
	for _, pattern := range o.Include {
		if pattern == "" || strings.ContainsAny(pattern, `\:`) || strings.HasPrefix(pattern, "/") || strings.Contains(pattern, "..") {
			return fmt.Errorf("output %s: include %q is not a relative slash pattern", o.Name, pattern)
		}
		if _, err := path.Match(strings.ReplaceAll(pattern, "**", "*"), "x"); err != nil {
			return fmt.Errorf("output %s: include %q: %v", o.Name, pattern, err)
		}
	}
	seen := map[string]bool{}
	for _, s := range o.Sources {
		if !brokerLabel.MatchString(s.Name) || strings.Contains(s.Name, ".") || seen[s.Name] {
			return fmt.Errorf("output %s: source name %q is invalid or repeated", o.Name, s.Name)
		}
		seen[s.Name] = true
		if err := localPath(s.Repo); err != nil {
			return fmt.Errorf("output %s: source %s: %w", o.Name, s.Name, err)
		}
	}
	if len(o.Sources) > 4 {
		return errors.New("an output names at most four sources")
	}
	return nil
}

// sourceRefs lists the checkouts of an output; the first one is the primary
// source, whose branch keeps and selects generations.
func (o *BrokerOutput) sourceRefs() []BrokerSourceRef {
	if len(o.Sources) > 0 {
		return o.Sources
	}
	repo := o.Repo
	if repo == "" {
		repo = o.Path
	}
	return []BrokerSourceRef{{Name: "source", Repo: repo}}
}

// matchGlob matches a slash path against a pattern where "*" is one segment
// part and "**" any number of whole segments.
func matchGlob(pattern, name string) bool {
	return matchSegments(strings.Split(pattern, "/"), strings.Split(name, "/"))
}

func matchSegments(p, n []string) bool {
	for len(p) > 0 {
		if p[0] == "**" {
			for i := 0; i <= len(n); i++ {
				if matchSegments(p[1:], n[i:]) {
					return true
				}
			}
			return false
		}
		if len(n) == 0 {
			return false
		}
		if ok, _ := path.Match(strings.ToLower(p[0]), strings.ToLower(n[0])); !ok {
			return false
		}
		p, n = p[1:], n[1:]
	}
	return len(n) == 0
}

// dirMayMatch reports whether files below dir could match the pattern, so a
// walk skips unrelated trees (an engine folder holds far more than binaries).
func dirMayMatch(pattern, dir string) bool {
	p := strings.Split(pattern, "/")
	d := strings.Split(dir, "/")
	for i, seg := range d {
		if i >= len(p) {
			return false
		}
		if p[i] == "**" {
			return true
		}
		if ok, _ := path.Match(strings.ToLower(p[i]), strings.ToLower(seg)); !ok {
			return false
		}
	}
	return true
}

func (o *BrokerOutput) included(rel string) bool {
	if len(o.Include) == 0 {
		return true
	}
	for _, pattern := range o.Include {
		if matchGlob(pattern, rel) {
			return true
		}
	}
	return false
}

func (o *BrokerOutput) mayInclude(dir string) bool {
	if len(o.Include) == 0 {
		return true
	}
	for _, pattern := range o.Include {
		if dirMayMatch(pattern, dir) {
			return true
		}
	}
	return false
}
