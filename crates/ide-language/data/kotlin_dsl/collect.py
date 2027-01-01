#!/usr/bin/env python3
"""Collects what IntelliJ IDEA's colours of Kotlin calls depend on from the sources of libraries.

    collect.py <folder>

`<folder>` has shallow clones named as in TABLES (see README.md beside this file). Ktor 2, Ktor 3 and Ktor from
3.3.2 on mark different things, so each has a table of its own. The tables have

    F  package  owner  name  style  flags  block  receiver   a function; `owner` is the class of a member
    P  package  owner  name  flags  type           a property
    C  name  style  supertypes                     a class whose members are listed, or a marked one

`style` is the DSL style, 0 for none. `flags`: `s` suspend, `e` extension, `v` a `var`. `block` is the receiver of its last function type. IDEA's rules are those of
KotlinDslSemanticAnalyzer and KotlinFunctionCallSemanticAnalyzer.
"""
import re
import sys
from collections import defaultdict
from pathlib import Path

TABLES = {
    "ktor3.3.2.tsv": ["ktor3.3.2"],
    "ktor3.tsv": ["ktor3"],
    "ktor2.tsv": ["ktor2"],
    "others.tsv": ["koin", "kotlinx.coroutines", "kotlinx.html", "kotlinx-rpc"],
}
# Sources of other things than the libraries themselves.
SKIP = re.compile(r"/(test|tests|jvmTest|commonTest|\w*[tT]est|benchmarks?|examples?|samples?|buildSrc|build-logic|"
                  r"integration-testing|generated-code|protobuf-\w+|conformance\w*|ui|site|protoc-gen|compiler-plugin|gradle-plugin|ktor-compiler-plugin|"
                  r"build-settings-logic|dokka-plugin|ktor-test-base|ktor-shared-test\w*)/")


def java_hash(text):
    value = 0
    for c in text:
        value = (31 * value + ord(c)) & 0xFFFFFFFF
    return value - (1 << 32) if value >> 31 else value


def style_of(marker):
    """`styleIdByFQName` of IDEA: the remainder has the sign of the hash, as in Java."""
    return abs(java_hash(marker)) % 4 + 1


def blank(text):
    """The text without comments and the contents of strings, each byte in its place."""
    out, i, n = list(text), 0, len(text)
    while i < n:
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
        elif text.startswith("/*", i):
            depth, end = 1, i + 2
            while end < n and depth:
                if text.startswith("/*", end):
                    depth, end = depth + 1, end + 2
                elif text.startswith("*/", end):
                    depth, end = depth - 1, end + 2
                else:
                    end += 1
        elif text.startswith('"""', i):
            end = text.find('"""', i + 3)
            end = n if end < 0 else end + 3
            # More quotes before the closing ones belong to the string.
            while 0 < end < n and text[end] == '"':
                end += 1
        elif text[i] in "\"'":
            end = i + 1
            while end < n and text[end] != text[i] and text[end] != "\n":
                end += 2 if text[end] == "\\" else 1
            end = min(end + 1, n)
        else:
            i += 1
            continue
        for at in range(i, end):
            if out[at] != "\n":
                out[at] = " "
        i = end
    return "".join(out)


def closing(text, at):
    """The place of the bracket that closes the one at `at`; `<` counts `->` out."""
    pairs = {"(": ")", "{": "}", "[": "]", "<": ">"}
    opened, close, depth = text[at], pairs[text[at]], 0
    # A comparison opens nothing.
    for i in range(at, min(len(text), at + 2000) if opened == "<" else len(text)):
        if text[i] == opened:
            depth += 1
        elif text[i] == close and not (close == ">" and text[i - 1] == "-"):
            depth -= 1
            if not depth:
                return i
    return at if opened == "<" else len(text) - 1


def simple(ty):
    """`Config` of `a.b.Config<T>?`, `Outer.Config` of `a.Outer.Config`."""
    ty = re.sub(r"@[\w.]+(\([^)]*\))?\s*", "", ty).strip().strip("()").strip()
    parts = [part.strip("` ") for part in ty.split("<")[0].rstrip("?").strip().split(".")]
    # A class in another one is known with it: `BasicAuthenticationProvider.Config`.
    names = [part for part in parts if part[:1].isupper()] or parts[-1:]
    return ".".join(names) if all(re.fullmatch(r"\w+", name) for name in names) else ""


def split_top(text):
    parts, depth, start = [], 0, 0
    for i, c in enumerate(text):
        if c in "(<[{":
            depth += 1
        elif c in ")]}" or c == ">" and text[i - 1] != "-":
            depth -= 1
        elif c == "," and not depth:
            parts.append(text[start:i])
            start = i + 1
    return [p for p in parts + [text[start:]] if p.strip()]


def type_end(text, at):
    """The end of the type that starts at `at`."""
    while at < len(text):
        while at < len(text) and text[at] in " \n\t":
            at += 1
        if text.startswith("@", at):
            at = re.compile(r"@[\w.]+").match(text, at).end()
            continue
        if text[at : at + 1] in ("(", "<"):
            at = closing(text, at) + 1
        else:
            word = re.compile(r"[\w.`]+").match(text, at)
            if not word:
                return at
            at = word.end()
            if word[0] in ("suspend", "out", "in"):
                continue
        rest = re.compile(r"\s*(<|\?|\.|->|\()").match(text, at)
        if not rest or rest[1] == "(" and not text[:at].rstrip().endswith("."):
            return at
        at = rest.end() - (1 if rest[1] in "<(" else 0)
        if rest[1] == "?" and not re.compile(r"\s*(\.|->)").match(text, at):
            return at
    return at


class Library:
    def __init__(self):
        self.markers = {}
        # By simple name: its markers, supertypes and whether the class is an annotation.
        self.classes = defaultdict(lambda: (set(), set()))
        self.blocks = {}
        self.functions = []
        self.properties = []

    def read(self, path):
        text = blank(path.read_text(errors="ignore"))
        package = re.search(r"^\s*package\s+([\w.`]+)", text, re.M)
        package = package[1].replace("`", "") if package else ""
        if re.search(r"\.(internal|cio|bits|pool|date|collections|debug|scheduling|selects)\b", package + "."):
            return
        for alias in re.finditer(r"typealias\s+(\w+)(?:<[^=]*>)?\s*=\s*([^\n]+)", text):
            receiver = self.receiver_of(alias[2])
            if receiver:
                self.blocks[alias[1]] = receiver
        # The classes around a place, with where each ends.
        around = []
        pattern = re.compile(r"(?<![\w.:`])(class|interface|object|fun|val|var)(?![\w`])")
        at = 0
        while match := pattern.search(text, at):
            start, word = match.start(), match[1]
            at = match.end()
            while around and around[-1][1] < start:
                around.pop()
            before, annotations = self.modifiers(text, start)
            hidden = before & {"private", "internal"}
            if word in ("class", "interface", "object"):
                named = re.compile(r"\s+(`?\w+`?)").match(text, at)
                name = named[1].strip("`") if named else ""
                if word == "object" and not named and "companion" not in before:
                    continue
                name = ".".join([outer for outer, _ in around] + [name or "Companion"])
                at = self.class_(text, named.end() if named else at, name, before, annotations, package, around)
                continue
            # A function or a property: a body is not read, only classes have members.
            generics = re.compile(r"\s*<").match(text, at)
            bounds = {}
            if generics:
                end = closing(text, generics.end() - 1)
                for own in split_top(text[generics.end() : end]):
                    own = re.sub(r"\breified\b", "", own).split(":", 1)
                    if len(own) > 1 and simple(own[1]) != "Any":
                        bounds[own[0].strip()] = simple(own[1])
                at = end + 1
            inside = [name for name, _ in around]
            if word == "fun" and re.compile(r"\s+interface").match(text, at):
                continue
            at = self.callable(text, at, word, package, inside, before, annotations, hidden, bounds)

    def modifiers(self, text, start):
        """The modifiers and annotations before the declaration at `start`."""
        far = max(0, start - 1500)
        from_ = max(text.rfind(c, far, start) for c in "{};")
        head = text[max(from_ + 1, far) : start]
        # The arguments of an annotation may take several lines.
        at = 0
        while opened := re.compile(r"@[\w.:]+\(").search(head, at):
            end = closing(head, opened.end() - 1)
            head = head[: opened.end() - 1] + head[end + 1 :]
            at = opened.end() - 1
        # Behind the last line before it that is no modifier.
        kept = []
        for line in reversed(head.split("\n")):
            line = line.strip()
            # Modifiers are lower-case words; an annotation may have arguments.
            plain = re.sub(r"@[\w.:]+(\(.*\))?", "", line)
            if line and kept and any(not (word.isalpha() and word.islower()) for word in plain.split()):
                break
            kept.append(line)
        head = " ".join(reversed(kept))
        annotations = {a.split(".")[-1].split(":")[-1] for a in re.findall(r"@([\w.:]+)", head)}
        return set(re.findall(r"\b[a-z]+\b", re.sub(r"@[\w.:]+(\([^)]*\))?", "", head))), annotations

    def class_(self, text, at, name, before, annotations, package, around):
        if "DslMarker" in annotations:
            self.markers[name] = f"{package}.{name}"
        end = re.compile(r"[{]|\n\s*\n|\n(?=\s*(?:@|public|private|internal|fun|val|var|class|interface|object|\}))")
        header, i = "", at
        while i < len(text):
            if text[i] in "(<":
                close = closing(text, i)
                if text[i] == "(" and ":" not in header:
                    # `class RoutingContext(public val call: RoutingCall)`
                    for own in split_top(text[i + 1 : close]):
                        named = re.search(r"\b(?:val|var)\s+(\w+)\s*:", own)
                        if named and not re.search(r"\b(private|internal)\b", own):
                            self.properties.append((package, name, named[1], "", ""))
                i = close + 1
                continue
            if end.match(text, i):
                break
            header += text[i]
            i += 1
        supers = header.split(":", 1)[1] if ":" in header else ""
        supers = {simple(s.split(" by ")[0]) for s in split_top(supers)} - {""}
        marks, known = self.classes[name]
        marks |= annotations
        known |= supers
        if i < len(text) and text[i] == "{":
            # Members of a hidden class are of no use; its supertypes may be.
            around.append((name.split(".")[-1], closing(text, i)))
            return i + 1
        return i

    def receiver_of(self, ty):
        """The receiver of a function type: `Route` of `suspend Route.(Int) -> Unit`."""
        found = re.match(r"\s*(?:@[\w.]+(?:\([^)]*\))?\s*)*\(?\s*(?:@[\w.]+\s*)*(?:suspend\s+)?((?:[\w.`]+\.)?\w+)", ty)
        if not found:
            return ""
        at = found.end()
        rest = ty[at:].lstrip()
        if rest.startswith("<"):
            rest = rest[closing(rest, 0) + 1 :].lstrip()
        if re.match(r"\.?\(", rest) and "->" in rest:
            # Without type arguments the dot before the parentheses was not taken.
            return simple(found[1]) if rest.startswith(".") else ""
        return self.blocks.get(simple(found[1]), "") if not rest.startswith("(") else ""

    def callable(self, text, at, word, package, inside, before, annotations, hidden, bounds):
        while at < len(text) and text[at] in " \n\t":
            at += 1
        name = re.compile(r"`?\w+`?(?=\s*[(:=\n]|\s+by\b|\s*$)").match(text, at)
        receiver = ""
        if not name:
            end = type_end(text, at)
            whole = text[at:end]
            if end < len(text) and text[end] == ".":
                end += 1
            cut = re.search(r"\.\s*(`?\w+`?)\s*$", whole)
            if cut:
                receiver, own = simple(whole[: cut.start()]), cut[1]
            else:
                own = re.compile(r"\s*(`?\w+`?)").match(text, end)
                receiver, own = simple(whole), own[1] if own else ""
                end = end + len(own) if own else end
            at, name = end, own.strip("`")
        else:
            at, name = name.end(), name[0].strip("`")
        owner = ".".join(inside)
        if word != "fun":
            ty = re.compile(r"\s*:\s*").match(text, at)
            kind = ""
            if ty:
                args = text[ty.end() : type_end(text, ty.end())]
                # What `install(X)` configures is the type argument of the plugin.
                listed = re.search(r"Plugin\s*<(.*)>", args, re.S)
                kind = next((t for t in map(simple, split_top(listed[1])) if t.endswith(("Config", "Configuration", "Options", "Application"))), "") if listed else ""
            flags = ("e" if receiver else "") + ("v" if word == "var" else "")
            if name and not hidden and "const" not in before:
                self.properties.append((package, owner, name, flags, kind))
            # What it is set to, with its braces; accessors have bodies of their own.
            line = text.find("\n", at)
            value = re.compile(r"[^\n]*?(=|\bby\b)").match(text, at)
            return self.body_end(text, value.end() - 1 if value[1] == "=" else value.end()) if value else max(at, line)
        opened = re.compile(r"\s*\(").match(text, at)
        if not opened:
            return at
        close = closing(text, opened.end() - 1)
        types = []
        for parameter in split_top(text[opened.end() : close]):
            ty = re.search(r":\s*(.*)", parameter, re.S)
            if ty:
                types.append(self.receiver_of(ty[1]) or "")
        if name and not hidden:
            suspends = "suspend" in before
            # A type parameter has no marker, whatever it extends: `install` of Ktor is an extension to IDEA.
            extends = bool(receiver)
            receiver = "" if receiver in bounds else receiver
            self.functions.append((package, owner, name, annotations, receiver, extends, types, suspends))
        return self.body_end(text, close + 1)

    def body_end(self, text, at):
        """The end of the body behind a signature, whose own declarations are nobody's members."""
        depth = 0
        while at < len(text):
            c = text[at]
            if c == "{":
                close = closing(text, at) + 1
                if not depth:
                    return close
                at = close
                continue
            if c == "=" and not depth:
                # An expression: up to the end of a line that no bracket or operator goes over.
                at += 1
                while at < len(text):
                    if text[at] in "({[":
                        at = closing(text, at) + 1
                        continue
                    if text[at] == "}":
                        return at
                    if text[at] == "\n" and text[max(0, at - 200) : at].rstrip()[-1:] not in "=+-:,&|" and not re.compile(
                        r"\s*(\.|\?|\+|&&|\|\||else\b)"
                    ).match(text, at):
                        return at
                    at += 1
                return at
            if c in "(<":
                at = closing(text, at) + 1
                continue
            if c == "\n" and not re.compile(r"\s*(:|=|\{|where\b)").match(text, at) or c == "}":
                return at
            at += 1
        return at

    def marker(self, name, seen=()):
        """The DSL marker of a class or of one it extends."""
        if name not in self.classes or name in seen:
            return None
        marks, supers = self.classes[name]
        for mark in sorted(marks):
            if mark in self.markers:
                return self.markers[mark]
        return next((m for m in (self.marker(s, (*seen, name)) for s in sorted(supers)) if m), None)

    def rows(self):
        found = {}
        for package, owner, name, annotations, receiver, extends, types, suspends in self.functions:
            marks = [self.marker(t) for t in types if t]
            marks += [self.marker(receiver), self.marker(owner) if owner else None]
            marks += [self.markers.get(a) for a in sorted(annotations)]
            marker = next((m for m in marks if m), None)
            block = next((t for t in reversed(types) if t), "")
            # A builder `request { }` is another function than `client.request(…)`.
            key = (package, owner, name, extends)
            old = found.get(key)
            new = [marker, suspends, extends, block, receiver]
            if old:
                # Of overloads the one that is a DSL says what the name looks like.
                new = [old[0] or marker, old[1] and suspends, extends, old[3] or block, old[4] or receiver]
            found[key] = new
        return found


def table(root, libraries):
    functions, properties, classes, marked = {}, {}, defaultdict(set), {}
    for name in libraries:
        library = Library()
        files = [p for p in sorted((root / name).rglob("*.kt")) if not SKIP.search("/" + str(p.relative_to(root)))]
        # Twice: aliases and classes are used before they are declared.
        for path in files:
            library.read(path)
        library.functions.clear()
        library.properties.clear()
        for path in files:
            library.read(path)
        for key, (marker, suspends, extends, block, receiver) in library.rows().items():
            style = str(style_of(marker)) if marker else "0"
            flags = ("s" if suspends else "") + ("e" if extends else "")
            if key not in functions or functions[key][0] == "0":
                functions[key] = (style, flags, block, receiver)
        for package, owner, own, flags, kind in library.properties:
            properties.setdefault((package, owner, own), (flags, kind))
        for own, (_, supers) in list(library.classes.items()):
            classes[own] |= supers
            marker = library.marker(own)
            if marker:
                marked[own] = str(style_of(marker))
        print(name, len(files), "files", library.markers, file=sys.stderr)
    # Members are looked up in the blocks they stand in only.
    used, more = set(), {f[2] for f in functions.values() if f[2]} | {k for _, k in properties.values() if k}
    # Receivers of functions that programs write.
    more |= {"Application", "Route", "Routing", "ApplicationTestBuilder", "Module", "Scope", "CoroutineScope"}
    while more:
        own = more.pop()
        if own not in used:
            used.add(own)
            more |= classes.get(own, set())
    out = []
    for (package, owner, name, _), found in functions.items():
        if not owner or owner in used:
            out.append(("F", package, owner, name, *found))
    for (package, owner, name), (flags, kind) in properties.items():
        if (not owner or owner in used):
            out.append(("P", package, owner, name, flags, kind))
    for own in used:
        supers = sorted(classes.get(own, set()) & used)
        if supers or own in marked:
            out.append(("C", own, marked.get(own, "0"), " ".join(supers)))
    return "".join("\t".join(row) + "\n" for row in sorted(out))


for file, libraries in TABLES.items():
    (Path(__file__).parent / file).write_text(table(Path(sys.argv[1]), libraries))
