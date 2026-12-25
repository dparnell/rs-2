package spawn

import (
	"io"
	"os"
	"sync"
	"testing"
)

// Children without a stdin, started from many threads that make pipes.
func TestSpawnPipes(t *testing.T) {
	shell := os.Getenv("COMSPEC")
	for range 25 {
		var wg sync.WaitGroup
		for range 8 {
			wg.Go(func() {
				r, w, err := os.Pipe()
				if err != nil {
					t.Error(err)
					return
				}
				if r.Fd() < 3 || w.Fd() < 3 {
					t.Errorf("pipe handles %d, %d", r.Fd(), w.Fd())
				}
				p, err := os.StartProcess(shell, []string{shell, "/c", "echo hi"}, &os.ProcAttr{Files: []*os.File{nil, w, os.Stderr}, Env: os.Environ()})
				w.Close()
				if err != nil {
					t.Error(err)
					return
				}
				b, err := io.ReadAll(r)
				r.Close()
				if string(b) != "hi\r\n" || err != nil {
					t.Errorf("read %q, %v", b, err)
				}
				p.Wait()
			})
		}
		wg.Wait()
	}
}
