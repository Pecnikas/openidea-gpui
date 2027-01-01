# JSON Lines

A log and a schema for its records.

- `events.jsonl` has no problems. Map `event.schema.json` to `*.jsonl` in **JSON Schema Mappings**, change a `level` to
  `"fatal"`, and only that record is marked.
- `broken.ndjson` has a mistake on each of the lines 2, 3, 4 (a value over three lines), 7, 8, 9 and 10. Its last line is
  cut off, as in a log that is being written: a hint, no error.
