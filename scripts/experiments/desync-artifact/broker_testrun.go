// Test runs: a broker job with kind=test, tied to the build it tested (output,
// branch, generation), with passed, failed and skipped counts and the names
// of failed tests. Results come from a JUnit XML report (any stack) or an
// Unreal automation report (index.json), or from the log the ue module follows.
package main

import (
	"bytes"
	"encoding/json"
	"encoding/xml"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"
)

const maxFailures = 50

// TestSummary is what a report says.
type TestSummary struct {
	Passed, Failed, Skipped int
	Failures                []string
}

func (s *TestSummary) fail(name string) {
	s.Failed++
	if len(s.Failures) < maxFailures {
		name = strings.Map(func(r rune) rune {
			if r < 32 {
				return ' '
			}
			return r
		}, name)
		if len(name) > 200 {
			name = name[:200]
		}
		s.Failures = append(s.Failures, name)
	}
}

func (s TestSummary) fields() map[string]string {
	return map[string]string{"kind": "test", "passed": strconv.Itoa(s.Passed), "failed": strconv.Itoa(s.Failed),
		"skipped": strconv.Itoa(s.Skipped), "total": strconv.Itoa(s.Passed + s.Failed + s.Skipped)}
}

type junitCase struct {
	Name      string    `xml:"name,attr"`
	ClassName string    `xml:"classname,attr"`
	Failure   *struct{} `xml:"failure"`
	Error     *struct{} `xml:"error"`
	Skipped   *struct{} `xml:"skipped"`
}

type junitSuite struct {
	Cases  []junitCase  `xml:"testcase"`
	Suites []junitSuite `xml:"testsuite"`
}

func (s junitSuite) walk(out *TestSummary) {
	for _, c := range s.Cases {
		name := c.Name
		if c.ClassName != "" {
			name = c.ClassName + "." + c.Name
		}
		switch {
		case c.Failure != nil || c.Error != nil:
			out.fail(name)
		case c.Skipped != nil:
			out.Skipped++
		default:
			out.Passed++
		}
	}
	for _, child := range s.Suites {
		child.walk(out)
	}
}

// parseTestReport reads JUnit XML or an Unreal automation index.json.
func parseTestReport(data []byte) (TestSummary, error) {
	var s TestSummary
	trimmed := bytes.TrimSpace(bytes.TrimPrefix(data, []byte("\xef\xbb\xbf")))
	if bytes.HasPrefix(trimmed, []byte("<")) {
		var root junitSuite
		if err := xml.Unmarshal(trimmed, &root); err != nil {
			return s, fmt.Errorf("JUnit report: %w", err)
		}
		root.walk(&s)
		return s, nil
	}
	var ue struct {
		Tests []struct {
			Name  string `json:"testDisplayName"`
			Path  string `json:"fullTestPath"`
			State string `json:"state"`
		} `json:"tests"`
	}
	if err := json.Unmarshal(trimmed, &ue); err != nil || ue.Tests == nil {
		return s, errors.New("not a JUnit XML or automation JSON report")
	}
	for _, t := range ue.Tests {
		name := t.Path
		if name == "" {
			name = t.Name
		}
		switch strings.ToLower(t.State) {
		case "success", "succeeded", "successwithwarnings":
			s.Passed++
		case "fail", "failed", "failure":
			s.fail(name)
		default:
			s.Skipped++
		}
	}
	return s, nil
}

// testCommand handles "broker-test CONFIG ID REPORT": the job gets the
// report's counts and failed names, and finishes failed if a test failed.
func testCommand(cfg *BrokerConfig, args []string) error {
	if len(args) != 2 || !jobID.MatchString(args[0]) {
		return errors.New("broker-test CONFIG JOB-ID REPORT (JUnit XML or automation index.json)")
	}
	data, err := os.ReadFile(args[1])
	if err != nil {
		return err
	}
	summary, err := parseTestReport(data)
	if err != nil {
		return err
	}
	j, err := finishTests(cfg, args[0], summary)
	if err != nil {
		return err
	}
	// The finished job, so a script sees what was recorded (and which
	// device it released) rather than nothing.
	printJSON(map[string]any{"job": j.ID, "state": j.State, "passed": summary.Passed, "failed": summary.Failed,
		"skipped": summary.Skipped, "device": j.Fields["device"]})
	return nil
}

func setFailures(cfg *BrokerConfig, id string, failures []string) error {
	path := filepath.Join(jobsDir(cfg), id+".json")
	var j BrokerJob
	if err := readJSONFile(path, 1024*1024, &j); err != nil {
		return err
	}
	j.Failures = failures
	return writeJSONFile(path, j)
}

func finishTests(cfg *BrokerConfig, id string, summary TestSummary) (BrokerJob, error) {
	path := filepath.Join(jobsDir(cfg), id+".json")
	var j BrokerJob
	if err := readJSONFile(path, 1024*1024, &j); err != nil {
		return j, errors.New("unknown job id")
	}
	if j.Fields == nil {
		j.Fields = map[string]string{}
	}
	for k, v := range summary.fields() {
		j.Fields[k] = v
	}
	j.Failures = summary.Failures
	j.State = "succeeded"
	if summary.Failed > 0 {
		j.State = "failed"
	}
	now := time.Now().UTC().Format(time.RFC3339)
	j.Updated, j.Finished = now, now
	if err := writeJSONFile(path, j); err != nil {
		return j, err
	}
	jobFreesDevice(cfg, j)
	return j, nil
}
