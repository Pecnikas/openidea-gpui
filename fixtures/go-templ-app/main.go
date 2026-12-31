// Command templlibrary prints the page of the library.
package main

import (
	"context"
	"os"

	"example.com/templlibrary/web"
)

func main() {
	books := []web.Book{{ID: 1, Title: "Go"}, {ID: 2, Title: "templ"}}
	if err := web.Page("Library", books).Render(context.Background(), os.Stdout); err != nil {
		panic(err)
	}
}
