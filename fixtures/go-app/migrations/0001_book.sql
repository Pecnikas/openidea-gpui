-- +goose Up
-- The books of the library.
CREATE TABLE book (id bigint PRIMARY KEY, title text NOT NULL);

-- +goose Down
DROP TABLE book;
