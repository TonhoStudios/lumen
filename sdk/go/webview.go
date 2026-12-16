// Package webview controls a separately installed Lumen runtime.
package webview

import (
	"encoding/binary"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
)

type View struct {
	mu     sync.Mutex
	child  *exec.Cmd
	input  io.WriteCloser
	output io.ReadCloser
}

func Open(path string) (*View, error) {
	if path == "" {
		path = os.Getenv("LUMEN_RUNTIME")
	}
	if path == "" {
		app, err := os.Executable()
		if err != nil {
			return nil, err
		}
		name := "lumen-webview"
		if runtime.GOOS == "windows" {
			name = "LumenWebView.exe"
		}
		path = filepath.Join(filepath.Dir(app), "Lumen", name)
		if _, err = os.Stat(path); err != nil {
			path = "/opt/lumen/runtime/lumen-webview"
			if runtime.GOOS == "windows" {
				path = filepath.Join(os.Getenv("LOCALAPPDATA"), "Lumen", "Runtime", name)
			}
		}
	}
	if !filepath.IsAbs(path) {
		return nil, errors.New("absolute runtime path required")
	}
	cmd := exec.Command(path, "--stdio")
	input, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	output, err := cmd.StdoutPipe()
	if err != nil {
		input.Close()
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	v := &View{child: cmd, input: input, output: output}
	data, err := v.Command("version")
	if err != nil || !strings.HasPrefix(string(data), "1 ") {
		v.Close()
		return nil, errors.New("Lumen startup failed")
	}
	return v, nil
}

func (v *View) Command(text string) ([]byte, error) {
	v.mu.Lock()
	defer v.mu.Unlock()
	if len(text) == 0 || len(text) > 4194336 {
		return nil, errors.New("invalid command length")
	}
	if err := binary.Write(v.input, binary.LittleEndian, uint32(len(text))); err != nil {
		return nil, err
	}
	if _, err := io.WriteString(v.input, text); err != nil {
		return nil, err
	}
	var n uint32
	if err := binary.Read(v.output, binary.LittleEndian, &n); err != nil {
		return nil, err
	}
	if n < 1 || n > 72*1024*1024 {
		return nil, errors.New("invalid response length")
	}
	buf := make([]byte, n)
	if _, err := io.ReadFull(v.output, buf); err != nil {
		return nil, err
	}
	if buf[0] != 0 {
		return nil, errors.New(string(buf[1:]))
	}
	return buf[1:], nil
}

func (v *View) LoadHTML(html string) error { _, err := v.Command("html " + html); return err }
func (v *View) LoadURL(url string) error   { _, err := v.Command("url " + url); return err }
func (v *View) Show() error                { _, err := v.Command("show"); return err }
func (v *View) Close() error {
	v.mu.Lock()
	defer v.mu.Unlock()
	if v.child == nil {
		return nil
	}
	v.input.Close()
	err := v.child.Wait()
	v.child = nil
	return err
}
