// The IDE's Playwright hook (`--import`, passed as a data: URL through NODE_OPTIONS): Playwright takes one more reporter
// from PW_TEST_REPORTER, next to those of the project, as a file. The reporter prints a record (`jsrecords.rs`) per
// finished test and leaves the console to the others. Runs in the user's Node, so plain code without dependencies;
// reporting must never break a test run.
import { createHash } from "node:crypto";
import { mkdirSync, renameSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";

const REPORTER = String.raw`
const { relative } = require("node:path");
const MARK = "@@openidea:test@@";
const ANSI = /\u001b\[[0-9;]*m/g;
const fileOf = (path) => relative(process.cwd(), path).split("\\").join("/");

module.exports = class {
  printsToStdio() {
    return false;
  }

  onBegin(config) {
    this.projects = (config.projects ?? []).length;
  }

  onTestEnd(test, result) {
    try {
      // Another attempt follows.
      if (result.status !== test.expectedStatus && result.status !== "skipped" && result.status !== "interrupted" && result.retry < test.retries) return;
      const [, project, , ...titles] = test.titlePath();
      const several = this.projects > 1 && project;
      const status = result.status === "skipped" || result.status === "interrupted" ? "skipped" : result.status === test.expectedStatus ? "passed" : "failed";
      const errors = status === "failed" ? (result.errors ?? []).map((e) => (e.stack || e.message || e.value || "") + (e.snippet ? "\n\n" + e.snippet : "")) : [];
      if (status === "failed" && errors.length === 0) errors.push("Expected to " + (test.expectedStatus === "failed" ? "fail, but passed" : "pass: " + result.status));
      const files = status === "failed" ? (result.attachments ?? []).filter((a) => a.path).map((a) => a.name + ": " + a.path) : [];
      const at = (status === "failed" && result.error?.location?.file === test.location.file && result.error.location) || test.location;
      const record = {
        path: [fileOf(test.location.file), ...(several ? ["[" + project + "]"] : []), ...titles],
        status,
        ms: result.duration,
        file: fileOf(test.location.file),
        line: at.line,
        col: at.column,
        error: errors.length ? [...errors, ...files].join("\n").replace(ANSI, "") : undefined,
      };
      process.stdout.write("\n" + MARK + JSON.stringify(record) + "\n");
    } catch {
      // A test without its usual shape: no record.
    }
  }

  onError(error) {
    try {
      const file = error.location?.file;
      if (!file) return;
      const record = { path: [fileOf(file)], status: "failed", file: fileOf(file), line: error.location.line, col: error.location.column, error: String(error.stack || error.message || error.value).replace(ANSI, "") };
      process.stdout.write("\n" + MARK + JSON.stringify(record) + "\n");
    } catch {
      // As above.
    }
  }
};
`;

if (!process.env.PW_TEST_REPORTER) {
  try {
    // A folder only this user writes to, and a name that says what is in the file.
    const folder = join(tmpdir(), `openidea-${process.getuid?.() ?? userInfo().username}`);
    mkdirSync(folder, { recursive: true, mode: 0o700 });
    const file = join(folder, `playwright-${createHash("sha256").update(REPORTER).digest("hex").slice(0, 16)}.cjs`);
    if (!existsSync(file)) {
      writeFileSync(`${file}.${process.pid}`, REPORTER, { mode: 0o600 });
      renameSync(`${file}.${process.pid}`, file);
    }
    process.env.PW_TEST_REPORTER = file;
  } catch {
    // No reporter: the run goes on without records.
  }
}
