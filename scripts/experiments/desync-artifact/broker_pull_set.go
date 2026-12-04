// Broker pull of outputs that must match (an output set: code and the data
// built with it), and the command a client runs on what it pulled
// (after_pull), so a transfer can carry plain inputs while the client still
// ends with a ready artifact.
package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

// BrokerPullSet names the label whose value ties the generations of a set
// together and the other outputs pulled with the configuration's own.
type BrokerPullSet struct {
	Label   string             `json:"label"`
	Outputs []BrokerPullMember `json:"outputs"`
	// RequireNewest fails the pull while the newest label value is not ready
	// in every output, instead of pulling the previous complete set.
	RequireNewest bool `json:"require_newest,omitempty"`
}

// BrokerPullMember is another output of a set and where it goes.
type BrokerPullMember struct {
	Output      string   `json:"output"`
	Destination string   `json:"destination"`
	Parts       []string `json:"parts,omitempty"`
	RemoveExtra bool     `json:"remove_extra,omitempty"`
	SeedFrom    []string `json:"seed_from,omitempty"`
}

// afterPullDefault bounds an after_pull command that names no limit.
const afterPullDefault = 120

func (cfg *BrokerPullConfig) checkSetAndAfterPull() error {
	if cfg.AfterPullMinutes < 0 || cfg.AfterPullMinutes > 24*60 {
		return errors.New("after_pull_minutes is 0..1440")
	}
	if len(cfg.AfterPull) > 0 && cfg.AfterPull[0] == "" {
		return errors.New("after_pull starts with the program to run")
	}
	if cfg.Set == nil {
		return nil
	}
	// A set may list all its outputs: the first is then the configuration's own.
	if cfg.Output == "" && len(cfg.Set.Outputs) > 0 {
		if cfg.Destination != "" || len(cfg.Parts) > 0 || len(cfg.SeedFrom) > 0 || cfg.RemoveExtra {
			return errors.New("set: name the output of the top-level destination, parts or seed_from, or move them into the set's first output")
		}
		first := cfg.Set.Outputs[0]
		cfg.Output, cfg.Destination, cfg.Parts, cfg.RemoveExtra, cfg.SeedFrom = first.Output, first.Destination, first.Parts, first.RemoveExtra, first.SeedFrom
		cfg.Set.Outputs = cfg.Set.Outputs[1:]
	}
	if cfg.Output == "" || !brokerName.MatchString(cfg.Output) {
		return errors.New("set: the configuration's output is missing or invalid")
	}
	if err := localPath(cfg.Destination); err != nil {
		return fmt.Errorf("set: %s destination: %w", cfg.Output, err)
	}
	if !brokerLabel.MatchString(cfg.Set.Label) {
		return errors.New("set: label is not a valid label name")
	}
	if len(cfg.Set.Outputs) == 0 || len(cfg.Set.Outputs) > 16 {
		return errors.New("set: a set has 2..17 outputs")
	}
	seen := map[string]bool{strings.ToLower(cfg.Output): true}
	dests := []string{cfg.Destination}
	for _, m := range cfg.Set.Outputs {
		if !brokerName.MatchString(m.Output) {
			return fmt.Errorf("set: output name %q is invalid", m.Output)
		}
		if seen[strings.ToLower(m.Output)] {
			return fmt.Errorf("set: output %q is named twice (the top-level output is the set's first; the set's outputs list the others, or all of them when the top level names none)", m.Output)
		}
		seen[strings.ToLower(m.Output)] = true
		if err := localPath(m.Destination); err != nil {
			return fmt.Errorf("set: %s destination: %w", m.Output, err)
		}
		for _, other := range dests {
			if within(m.Destination, other) || within(other, m.Destination) {
				return fmt.Errorf("set: the destinations of %s and another output overlap", m.Output)
			}
		}
		if within(m.Destination, cfg.State) {
			return errors.New("set: the state folder must be outside every destination")
		}
		if m.RemoveExtra && len(m.Parts) > 0 {
			return fmt.Errorf("set: %s: remove_extra applies to a whole output, not to parts", m.Output)
		}
		dests = append(dests, m.Destination)
	}
	return nil
}

// pullOutputWith pulls an output, the other outputs of its set and runs its
// after_pull command.
func pullOutputWith(cfg *BrokerPullConfig, log io.Writer, hooks PullHooks) (BrokerPulled, error) {
	if cfg.Set == nil && len(cfg.AfterPull) == 0 {
		return pullOne(cfg, log, hooks)
	}
	if err := cfg.checkSetAndAfterPull(); err != nil {
		return BrokerPulled{}, err
	}
	own := *cfg
	own.Set, own.AfterPull = nil, nil
	var members []BrokerPullConfig
	note := ""
	if cfg.Set != nil {
		ids, value, newer, err := chooseSet(cfg)
		if err != nil {
			return BrokerPulled{Output: cfg.Output}, err
		}
		if note = newer; note != "" {
			if cfg.Set.RequireNewest {
				return BrokerPulled{Output: cfg.Output, SetNote: note}, errors.New(note + "; require_newest refuses the previous set")
			}
			say(log, "%s %s", utcNow(), note)
		}
		own.Generation = ids[0]
		names := []string{cfg.Output + " " + ids[0]}
		for i, m := range cfg.Set.Outputs {
			c := own
			c.Output, c.Destination, c.Parts, c.RemoveExtra, c.SeedFrom = m.Output, m.Destination, m.Parts, m.RemoveExtra, m.SeedFrom
			c.Generation, c.Branch = ids[i+1], ""
			members = append(members, c)
			names = append(names, m.Output+" "+ids[i+1])
		}
		say(log, "%s pulling the set with %s=%s: %s", utcNow(), cfg.Set.Label, value, strings.Join(names, ", "))
	}
	result, err := pullOne(&own, log, hooks)
	result.SetNote = note
	if err != nil {
		return result, err
	}
	for i := range members {
		r, err := pullOne(&members[i], log, hooks)
		result.Set = append(result.Set, r)
		if err != nil {
			return result, fmt.Errorf("%s: %w", members[i].Output, err)
		}
	}
	if len(cfg.AfterPull) > 0 {
		if err := runAfterPull(cfg, &result, log); err != nil {
			return result, err
		}
	}
	return result, nil
}

// chooseSet picks the newest ready generation of the configuration's output
// whose label value every other output of the set has in a ready
// generation; it returns the generation IDs in the set's order, the value,
// and, when a newer value exists in some output but not ready in all of
// them, a note saying which output lacks it.
func chooseSet(cfg *BrokerPullConfig) ([]string, string, string, error) {
	client, err := newBrokerClient(cfg)
	if err != nil {
		return nil, "", "", err
	}
	outputs := []string{cfg.Output}
	for _, m := range cfg.Set.Outputs {
		outputs = append(outputs, m.Output)
	}
	lists := make([][]BrokerGeneration, len(outputs))
	for i, o := range outputs {
		var list struct {
			Generations []BrokerGeneration `json:"generations"`
		}
		if err := client.getJSON("/broker/v1/outputs/"+o+"/generations", &list); err != nil {
			return nil, "", "", fmt.Errorf("%s: %w", o, err)
		}
		lists[i] = list.Generations
	}
	label := cfg.Set.Label
	newest, lacking := "", []string(nil)
	for _, g := range lists[0] {
		if cfg.Generation != "" && g.ID != cfg.Generation {
			continue
		}
		if g.State != "ready" || (cfg.Generation == "" && cfg.Branch != "" && branchOf(g) != cfg.Branch) {
			continue
		}
		value := g.Labels[label]
		if value == "" {
			continue
		}
		ids, missing := []string{g.ID}, []string(nil)
		for i := 1; i < len(lists); i++ {
			id := ""
			for _, m := range lists[i] {
				if m.State == "ready" && m.Labels[label] == value {
					id = m.ID
					break
				}
			}
			if id == "" {
				missing = append(missing, outputs[i])
			}
			ids = append(ids, id)
		}
		if missing == nil {
			return ids, value, newestIncomplete(cfg, outputs, lists, value), nil
		}
		if newest == "" {
			newest, lacking = value, missing
		}
	}
	if newest == "" {
		return nil, "", "", fmt.Errorf("no ready generation of %s carries the label %s; publish each output of the set with the same %s=VALUE", cfg.Output, label, label)
	}
	return nil, "", "", fmt.Errorf("the newest %s=%s of %s is not ready in %s yet, and no older value is ready in every output of the set",
		label, newest, cfg.Output, strings.Join(lacking, ", "))
}

// newestIncomplete says so when the newest value of the set's label, in any
// of its outputs (ready or held), is newer than the chosen one: which
// outputs have it ready, held or not at all.
func newestIncomplete(cfg *BrokerPullConfig, outputs []string, lists [][]BrokerGeneration, chosen string) string {
	label, newestID, newest := cfg.Set.Label, "", ""
	for i, list := range lists {
		for _, g := range list {
			value := g.Labels[label]
			if value == "" || (g.State != "ready" && g.State != "held") || (i == 0 && cfg.Branch != "" && branchOf(g) != cfg.Branch) {
				continue
			}
			if g.ID > newestID {
				newestID, newest = g.ID, value
			}
			break
		}
	}
	if newest == "" || newest == chosen {
		return ""
	}
	var states []string
	for i, list := range lists {
		state := "missing"
		for _, g := range list {
			if g.Labels[label] != newest {
				continue
			}
			if g.State == "ready" {
				state = "ready"
				break
			}
			if g.State == "held" {
				state = "held until broker-confirm"
			}
		}
		states = append(states, outputs[i]+" "+state)
	}
	return fmt.Sprintf("the newest set %s=%s is incomplete (%s); pulling %s=%s", label, newest, strings.Join(states, ", "), label, chosen)
}

// labelPeers describes, for each label of a generation just confirmed, the
// other outputs that use the label: whether each has the same value ready,
// held or not at all. A set pull takes a value only once it is ready in
// every output of the set.
func labelPeers(store brokerStore, cfg *BrokerConfig, output string, g BrokerGeneration) []string {
	keys := make([]string, 0, len(g.Labels))
	for k := range g.Labels {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	lines := []string{}
	for _, k := range keys {
		v := g.Labels[k]
		states, complete := []string{output + " ready"}, true
		for _, o := range cfg.Outputs {
			if o.Name == output {
				continue
			}
			list, err := store.generations(o.Name)
			if err != nil {
				continue
			}
			uses, state := false, "missing"
			for _, other := range list {
				if _, ok := other.Labels[k]; ok {
					uses = true
				}
				if other.Labels[k] != v {
					continue
				}
				if other.State == "ready" {
					state = "ready"
				} else if other.State == "held" && state != "ready" {
					state = "held"
				}
			}
			if uses {
				states = append(states, o.Name+" "+state)
				complete = complete && state == "ready"
			}
		}
		if len(states) < 2 {
			continue
		}
		verdict := "complete"
		if !complete {
			verdict = "incomplete: set pulls keep the previous complete set"
		}
		lines = append(lines, fmt.Sprintf("%s=%s: %s (%s)", k, v, strings.Join(states, ", "), verdict))
	}
	return lines
}

func (r *BrokerPulled) changed() bool {
	if r.Delta+r.Full+r.Removed > 0 {
		return true
	}
	for i := range r.Set {
		if r.Set[i].changed() {
			return true
		}
	}
	return false
}

// runAfterPull runs the configuration's after_pull command in the
// destination, unless it already succeeded on these generations and nothing
// changed since. It gets the pull's result as a file (HGS_PULL_RESULT).
func runAfterPull(cfg *BrokerPullConfig, r *BrokerPulled, log io.Writer) error {
	key := r.Generation
	for _, m := range r.Set {
		key += "+" + m.Generation
	}
	marker := filepath.Join(cfg.State, "after-pull-"+cfg.Output+".json")
	var last struct {
		Generations string `json:"generations"`
	}
	if readJSONFile(marker, 64*1024, &last) == nil && last.Generations == key && !r.changed() {
		r.AfterPull = "skipped: it already ran on these generations"
		return nil
	}
	_ = os.Remove(marker)
	resultPath := filepath.Join(cfg.State, "pulled-"+cfg.Output+".json")
	if err := writeJSONFile(resultPath, r); err != nil {
		return err
	}
	minutes := cfg.AfterPullMinutes
	if minutes == 0 {
		minutes = afterPullDefault
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Duration(minutes)*time.Minute)
	defer cancel()
	cmd := exec.CommandContext(ctx, cfg.AfterPull[0], cfg.AfterPull[1:]...)
	cmd.Dir = cfg.Destination
	cmd.Env = append(os.Environ(), "HGS_PULL_OUTPUT="+r.Output, "HGS_PULL_GENERATION="+r.Generation, "HGS_PULL_DESTINATION="+cfg.Destination,
		"HGS_PULL_BRANCH="+r.Branch, "HGS_PULL_COMMIT="+r.Commit, "HGS_PULL_RESULT="+resultPath)
	if log != nil {
		cmd.Stdout, cmd.Stderr = log, log
	}
	// A child that keeps the output pipes open does not hold the pull.
	cmd.WaitDelay = 10 * time.Second
	say(log, "%s after_pull: running %s", utcNow(), filepath.Base(cfg.AfterPull[0]))
	started := time.Now()
	err := cmd.Run()
	if ctx.Err() == context.DeadlineExceeded {
		return fmt.Errorf("after_pull ran past %d minutes and was stopped; the files are pulled, and it runs again on the next pull", minutes)
	}
	if err != nil {
		return fmt.Errorf("after_pull failed (%v); the files are pulled, and it runs again on the next pull", err)
	}
	if err := writeJSONFile(marker, map[string]string{"generations": key}); err != nil {
		return err
	}
	r.AfterPull = "ran in " + time.Since(started).Round(time.Second).String()
	say(log, "%s after_pull: done in %s", utcNow(), time.Since(started).Round(time.Second))
	return nil
}

// printPullStatus prints the state of the configuration's last or running
// pull, and of the other outputs of its set.
func printPullStatus(cfg *BrokerPullConfig) error {
	s, err := readPullStatus(cfg)
	if err != nil {
		return err
	}
	if cfg.Set == nil {
		printJSON(s)
		return nil
	}
	all := []pullStatus{s}
	for _, m := range cfg.Set.Outputs {
		c := *cfg
		c.Output = m.Output
		if ms, err := readPullStatus(&c); err == nil {
			all = append(all, ms)
		}
	}
	printJSON(all)
	return nil
}
