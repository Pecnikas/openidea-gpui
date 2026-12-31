package store

import (
	"fmt"
	"net/http"
	"regexp"
)

// BookView is a book as the API shows it.
type BookView struct {
	ID    int64  `json:"id" db:"id"`
	Title string `json:"title,omitempty" db:"title"`
}

var isbn = regexp.MustCompile(`^(?P<prefix>97[89])-?\d{1,5}[\d-]+(\d|X)$`)

const sample = `{"id": 1, "title": "Go", "tags": ["code", null], "lent": false}`

// Describe tells a book by its number.
func Describe(book BookView) (string, error) {
	if !isbn.MatchString(book.Title) {
		return "", fmt.Errorf("book %d: %q is no ISBN", book.ID, book.Title)
	}
	return fmt.Sprintf(`{"id": %d, "title": "%s"}`, book.ID, book.Title), nil
}

// Routes serves the sample book.
func Routes(mux *http.ServeMux) {
	mux.HandleFunc("GET /books/{id}", func(w http.ResponseWriter, _ *http.Request) {
		fmt.Fprint(w, sample)
	})
}
