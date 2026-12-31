package main

import (
	"encoding/json"
	"fmt"
	"math/rand"
	"os"
	"strconv"
	"strings"

	"github.com/moby/patternmatcher"
	"github.com/moby/patternmatcher/ignorefile"
)

func main() {
	n, _ := strconv.Atoi(os.Args[1])
	r := rand.New(rand.NewSource(7))
	parts := []string{"a", "b", "ab", "*", "**", "a*", "*b", "?", "[ab]", "[^a]", "a.b", "*.b", "**b", "b**", ".", "..", "\\*", "[a-b]b", "a?"}
	names := []string{"a", "b", "ab", "a.b", "ba", "abb", "*", "c"}
	seq := func(from []string, max int) string {
		var out []string
		for i := 0; i <= r.Intn(max); i++ {
			out = append(out, from[r.Intn(len(from))])
		}
		return strings.Join(out, "/")
	}
	for i := 0; i < n; i++ {
		var lines []string
		for j := 0; j <= r.Intn(3); j++ {
			p := seq(parts, 3)
			if r.Intn(6) == 0 {
				p = "/" + p
			}
			if j > 0 && r.Intn(2) == 0 {
				p = "!" + p
			}
			if r.Intn(8) == 0 {
				p += "/"
			}
			lines = append(lines, p)
		}
		text := strings.Join(lines, "\n")
		path := seq(names, 4)
		pats, err := ignorefile.ReadAll(strings.NewReader(text))
		if err != nil {
			continue
		}
		m, err := patternmatcher.New(pats)
		if err != nil {
			continue
		}
		got, err := m.MatchesOrParentMatches(path)
		if err != nil {
			continue
		}
		j, _ := json.Marshal([]any{text, path, got})
		fmt.Println(string(j))
	}
}
