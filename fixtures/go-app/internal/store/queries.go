package store

import (
	"context"
	"database/sql"
	"fmt"
)

const bookColumns = `b.id, b.title, coalesce(b.year, 0) AS year`

const findBook = `
	-- One book with its author.
	SELECT ` + bookColumns + `, a.name
	FROM book b
	LEFT JOIN author a ON a.id = b.author_id
	WHERE b.id = $1`

// BookTitle reads the title of one book.
func BookTitle(ctx context.Context, db *sql.DB, id int64) (string, error) {
	var title string
	err := db.QueryRowContext(ctx, "SELECT title FROM book WHERE id = $1", id).Scan(&title)
	if err != nil {
		return "", fmt.Errorf("select from book: %w", err)
	}
	return title, nil
}

// CountRows counts the rows of a table.
func CountRows(ctx context.Context, db *sql.DB, table string) (n int, err error) {
	query := fmt.Sprintf(`SELECT count(*) FROM %s WHERE deleted_at IS NULL`, table)
	err = db.QueryRowContext(ctx, query).Scan(&n)
	return n, err
}

// FindBook reads one book with its author.
func FindBook(ctx context.Context, db *sql.DB, id int64) *sql.Row {
	return db.QueryRowContext(ctx, findBook, id)
}
