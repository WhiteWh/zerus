package main

import (
	"crypto/sha256"
	"encoding/hex"
	"io"
	"os"
	"path/filepath"
	"testing"
)

// A partial file resumes only for the content it was started for. One left
// by a pull of an earlier generation (another file at the same path) is begun
// again; one for the same content continues where it stopped.
func TestPullResumesAPartialFileOnlyForItsOwnContent(t *testing.T) {
	f := newBrokerFixture(t, "store")
	content := randomBytes(t, 3*int(MiB))
	writeFile(t, filepath.Join(f.source, "game.pkg"), content)
	if _, err := publishOutput(f.cfg, "game", nil); err != nil {
		t.Fatal(err)
	}
	f.start()
	sum := sha256.Sum256(content)
	published := hex.EncodeToString(sum[:])

	for _, c := range []struct {
		name    string
		partial []byte
		started string // the content name beside the partial file; "" for none
		resumes bool
	}{
		{"an earlier generation's partial file", randomBytes(t, int(MiB)), "0123" + published[4:], false},
		{"a partial file without a content name", content[:MiB], "", false},
		{"the same content's partial file", content[:MiB], published, true},
	} {
		t.Run(c.name, func(t *testing.T) {
			dest := filepath.Join(t.TempDir(), "dest")
			tmp := partName(filepath.Join(dest, "game.pkg"))
			writeFile(t, tmp, c.partial)
			if c.started != "" {
				writeFile(t, partFor(tmp), []byte(c.started))
			}
			got, err := pullOutput(f.pullConfig(dest), io.Discard)
			if err != nil {
				t.Fatal(err)
			}
			received, err := os.ReadFile(filepath.Join(dest, "game.pkg"))
			if err != nil || string(received) != string(content) {
				t.Fatalf("pulled file differs: %v", err)
			}
			want := int64(len(content))
			if c.resumes {
				want -= int64(MiB)
			}
			if got.ReceivedBytes != want {
				t.Fatalf("received %d bytes, want %d", got.ReceivedBytes, want)
			}
			for _, left := range []string{tmp, partFor(tmp)} {
				if _, err := os.Stat(left); !os.IsNotExist(err) {
					t.Fatalf("%s stayed", filepath.Base(left))
				}
			}
		})
	}
}
