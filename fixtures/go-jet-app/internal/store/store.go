package store

import (
	"github.com/go-jet/jet/v2/postgres"

	"example.com/library/internal/gen/library/public/table"
)

// Titles selects the titles of all books.
func Titles() postgres.SelectStatement {
	return table.Book.
		SELECT(table.Book.ID, table.Book.Title).
		ORDER_BY(table.Book.Title)
}
