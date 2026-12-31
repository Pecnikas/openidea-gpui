-- The PostgreSQL database `library` the go-jet code was generated from.
CREATE TYPE mood AS ENUM ('good', 'bad');

CREATE TABLE author (
    id   bigint PRIMARY KEY,
    name text NOT NULL
);

CREATE TABLE book (
    id        bigint PRIMARY KEY,
    title     text NOT NULL,
    year      integer,
    author_id bigint REFERENCES author,
    mood      mood
);

CREATE VIEW recent_book AS
SELECT id, title FROM book WHERE year > 2020;
