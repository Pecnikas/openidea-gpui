// Outside every tsconfig: TypeScript checks this file in an inferred project.
const version = "0.1.0";

export function releaseNotes(changes: string[]): string {
  return [`# ${version}`, ...changes.map((c) => `- ${c}`)].join("\n");
}

console.log(releaseNotes(["first release"]));
