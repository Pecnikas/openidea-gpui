package store

import (
	"context"

	. "github.com/go-jet/jet/v2/postgres"

	"example.com/library/internal/gen/library/public/table"
)

type getter interface {
	Get(ctx context.Context, dest any, query string, args ...any) error
}

type bookRow struct {
	ID    int64  `db:"id"`
	Title string `db:"title"`
	Count int64  `db:"count"`
}

// The name of the second column is misspelled on purpose.
func bookColumns() []Projection {
	return []Projection{table.Book.ID.AS("id"), table.Book.Title.AS("titel")}
}

// Book reads one book.
func Book(ctx context.Context, db getter, id int64) (*bookRow, error) {
	columns := bookColumns()
	stmt := SELECT(columns[0], columns[1:]...).FROM(table.Book).WHERE(table.Book.ID.EQ(Int(id)))
	query, args := stmt.Sql()
	row := new(bookRow)
	return row, db.Get(ctx, row, query, args...)
}
