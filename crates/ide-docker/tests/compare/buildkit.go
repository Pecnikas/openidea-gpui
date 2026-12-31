// Records what BuildKit says about the shared Dockerfiles, for tests/dockerfile.rs. In a copy of this folder:
//
//	go mod init buildkit && go get github.com/moby/buildkit@v0.35.2 && go mod tidy
//	go run . <path of fixtures/dockerfile>
package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/moby/buildkit/client/llb"
	"github.com/moby/buildkit/client/llb/sourceresolver"
	"github.com/moby/buildkit/frontend/dockerfile/dockerfile2llb"
	"github.com/moby/buildkit/frontend/dockerfile/parser"
	"github.com/moby/buildkit/solver/pb"
	digest "github.com/opencontainers/go-digest"
)

type found struct {
	// The error that stops the build, and its line from 1 (0: not told).
	Error string `json:"error,omitempty"`
	Line  int    `json:"line,omitempty"`
	// `Rule:line`
	Lint []string `json:"lint,omitempty"`
}

// resolver answers for every image without the network.
type resolver struct{}

func (resolver) ResolveImageConfig(_ context.Context, ref string, _ sourceresolver.Opt) (string, digest.Digest, []byte, error) {
	return ref, "", []byte(`{"os":"linux","architecture":"amd64","config":{"Env":["PATH=/usr/bin"]},"rootfs":{"type":"layers","diff_ids":["sha256:0123456789012345678901234567890123456789012345678901234567890123"]}}`), nil
}

func check(text []byte) (out found) {
	caps := pb.Caps.CapSet(pb.Caps.All())
	opt := dockerfile2llb.ConvertOpt{
		LLBCaps:      &caps,
		MetaResolver: resolver{},
		AllStages:    true,
		SourceMap:    llb.NewSourceMap(nil, "Dockerfile", "", text),
		Warn: func(rule, _, _, _ string, at []parser.Range) {
			line := 0
			if len(at) > 0 {
				line = at[0].Start.Line
			}
			out.Lint = append(out.Lint, fmt.Sprintf("%s:%d", rule, line))
		},
	}
	if _, err := dockerfile2llb.Dockerfile2LLB(context.Background(), text, opt); err != nil {
		out.Error = err.Error()
		var located *parser.LocationError
		if errors.As(err, &located) && len(located.Locations) > 0 && len(located.Locations[0]) > 0 {
			out.Line = located.Locations[0][0].Start.Line
		}
	}
	sort.Strings(out.Lint)
	return out
}

func main() {
	dir := os.Args[1]
	text, err := os.ReadFile(filepath.Join(dir, "cases.txt"))
	if err != nil {
		panic(err)
	}
	var lines []string
	for _, c := range strings.Split("\n"+string(text), "\n=== ")[1:] {
		name, body, _ := strings.Cut(c, "\n")
		key, _ := json.Marshal(name)
		value, _ := json.Marshal(check([]byte(body + "\n")))
		lines = append(lines, fmt.Sprintf("%s: %s", key, value))
	}
	out := "{\n" + strings.Join(lines, ",\n") + "\n}\n"
	if err := os.WriteFile(filepath.Join(dir, "buildkit.json"), []byte(out), 0o644); err != nil {
		panic(err)
	}
}
