#!/usr/bin/env python3
"""Writes `gradle_words.rs`: which words of a Gradle script are what, from the class files of Gradle and of its Kotlin plugin.

    python3 -I gradle_words.py <gradle home> <folder with the kotlin-gradle-plugin*.jar files> > gradle_words.rs

IntelliJ IDEA colours a call by what it resolves to: a method of a class with a `@DslMarker` annotation, an extension
function, or any other method. Nothing resolves here, so the names are looked up in what this writes.
"""
import glob
import re
import sys
import zipfile


class C: pass
def parse(b):
    p=[8]
    def u(n):
        v=int.from_bytes(b[p[0]:p[0]+n],'big'); p[0]+=n; return v
    n=u(2); cp=[None]*n; i=1
    while i<n:
        t=u(1)
        if t==1:
            l=u(2); cp[i]=b[p[0]:p[0]+l].decode('utf8','replace'); p[0]+=l
        elif t in(7,8,16,19,20): cp[i]=(t,u(2))
        elif t in(3,4): u(4)
        elif t in(9,10,11,12,17,18): u(4)
        elif t in(5,6): u(8); i+=1
        elif t==15: u(3)
        i+=1
    c=C(); c.acc=u(2); name=lambda k: cp[cp[k][1]] if k else None
    c.name=name(u(2)); c.sup=name(u(2)); c.ifs=[name(u(2)) for _ in range(u(2))]; c.ann=set(); c.methods=[]; c.sig=None
    def ev():
        t=chr(u(1))
        if t=='e': u(4)
        elif t=='@': an()
        elif t=='[':
            for _ in range(u(2)): ev()
        else: u(2)
    def an():
        d=cp[u(2)]
        for _ in range(u(2)): u(2); ev()
        return d
    def attrs(o):
        for _ in range(u(2)):
            nm=cp[u(2)]; l=u(4); end=p[0]+l
            if nm in('RuntimeVisibleAnnotations','RuntimeInvisibleAnnotations'):
                for _ in range(u(2)): o.ann.add(an())
            elif nm=='Signature': o.sig=cp[u(2)]
            elif nm=='Code':
                u(4); k=u(4); p[0]+=k; k=u(2); p[0]+=8*k
                for _ in range(u(2)):
                    a=cp[u(2)]; l2=u(4); e2=p[0]+l2
                    if a=='LocalVariableTable':
                        for _ in range(u(2)):
                            u(4); v=cp[u(2)]; u(2); s=u(2)
                            if s==0 and v.startswith('$this$'): o.recv=True
                    p[0]=e2
            p[0]=end
    for kind in(0,1):
        for _ in range(u(2)):
            m=C(); m.acc=u(2); m.name=cp[u(2)]; m.desc=cp[u(2)]; m.ann=set(); m.sig=None; m.recv=False; attrs(m)
            if kind: c.methods.append(m)
    attrs(c); return c

GRADLE, KOTLIN = sys.argv[1], sys.argv[2]
MARKERS = {"Lorg/gradle/kotlin/dsl/GradleDsl;", "Lorg/jetbrains/kotlin/gradle/dsl/KotlinGradlePluginDsl;"}
# What Kotlin imports into every script.
STDLIB = ["kotlin", "kotlin/collections", "kotlin/comparisons", "kotlin/io", "kotlin/ranges", "kotlin/sequences", "kotlin/text"]


def load(jars, wanted):
    found = {}
    for jar in sorted(jars):
        archive = zipfile.ZipFile(jar)
        for entry in archive.namelist():
            if entry.endswith(".class") and wanted(entry):
                parsed = parse(archive.read(entry))
                found.setdefault(parsed.name, parsed)
    return found


def package(name):
    return name.rsplit("/", 1)[0]


gradle = [jar for jar in glob.glob(GRADLE + "/lib/*.jar") + glob.glob(GRADLE + "/lib/plugins/*.jar") if "/gradle-" in jar]
api = load(gradle, lambda e: e.startswith("org/gradle/") and "/internal/" not in e)
plugin = load(glob.glob(KOTLIN + "/*.jar"), lambda e: e.startswith("org/jetbrains/kotlin/gradle/"))
stdlib = load(glob.glob(GRADLE + "/lib/kotlin-stdlib-[0-9]*.jar"), lambda e: package(e) in STDLIB)


def plain(name):
    return re.fullmatch(r"[a-z][A-Za-z0-9]*", name) and not re.match(r"(get|set|is)[A-Z]|component\d", name)


def public(method):
    return method.acc & 1 and not method.acc & 0x1000 and plain(method.name)


def parameters(method):
    return re.findall(r"\[*(?:L[^;]+;|[BCDFIJSZ])", method.desc[1 : method.desc.index(")")])


def methods(*classes):
    return [m for c in classes for m in api[c].methods if public(m)]


def with_block(method):
    return parameters(method) == ["Lorg/gradle/api/Action;"]


def with_value(method):
    """Callable with a string or nothing where the extension takes one. A closure or a map is not what Kotlin passes."""
    return not parameters(method) or parameters(method)[0] in ("Ljava/lang/String;", "Ljava/lang/Object;", "[Ljava/lang/Object;")


def extensions(classes, packages):
    return {
        m.name
        for c in classes.values()
        if package(c.name) in packages
        for m in c.methods
        if m.acc & 8 and (m.acc & 1 or classes is stdlib) and m.recv and plain(m.name)
    }


def marked(name):
    """The methods called on a receiver of this class: IDEA looks at its own annotations."""
    found = api.get(name) or plugin.get(name)
    assert found.ann & MARKERS, name
    return {m.name for m in found.methods if public(m)}


def write(name, about, words):
    print(f"\n/// {about}")
    print(f"pub(super) const {name}: &[&str] = &[")
    for word in sorted(words):
        print(f'    "{word}",')
    print("];")


DSL = "org/gradle/kotlin/dsl/"
PLUGIN = "org/jetbrains/kotlin/gradle/dsl/"
extension = extensions(api, {"org/gradle/kotlin/dsl"}) - {"invoke", "provideDelegate", "getValue", "setValue"}
project, settings = methods("org/gradle/api/Project"), methods("org/gradle/api/initialization/Settings")
every = [m for c in api.values() if c.acc & 1 and not c.name.startswith(DSL) for m in c.methods if public(m)]
# A function that is only inlined, such as `println`, is private in the class file.
library = extensions(stdlib, STDLIB) - {m.name for m in every}
top = {
    m.name for c in stdlib.values() if c.name.endswith("Kt") or "Kt__" in c.name for m in c.methods
    if m.acc & 8 and not m.recv and not m.acc & 0x1000 and plain(m.name)
}
getter = lambda m: m.acc & 1 and re.match(r"get[A-Z]", m.name) and not parameters(m)
properties = {m.name[3].lower() + m.name[4:] for m in api["org/gradle/api/Project"].methods if getter(m)}



def mutable(classes):
    """Properties some class has a setter for, unless another has one of Gradle's own `Property` values of the name."""
    with_setter, values = set(), set()
    for c in classes:
        setters = {m.name[3:] for m in c.methods if m.acc & 1 and m.name.startswith("set") and len(parameters(m)) == 1}
        for m in c.methods:
            found = re.fullmatch(r"(?:get|is)([A-Z]\w*)", m.name)
            if not found or not m.acc & 1 or parameters(m):
                continue
            name = found.group(1)[0].lower() + found.group(1)[1:]
            if "org/gradle/api/provider/" in m.desc or "org/gradle/api/file/" in m.desc:
                values.add(name)
            elif found.group(1) in setters:
                with_setter.add(name)
    return with_setter - values


def inherited(name):
    found, queue = [], [name]
    while queue:
        c = api.get(queue.pop())
        if c:
            found.append(c)
            queue += [parent for parent in [c.sup] + c.ifs if parent]
    return found


print("//! Written by `gradle_words.py`: don't change it by hand.")
write("SCRIPT", "Of the script itself, which has a DSL marker.", marked(DSL + "KotlinBuildScript") | marked(DSL + "KotlinSettingsScript") - {"apply"})
write("PLUGINS", "Of `plugins { … }`, which has a DSL marker.", marked(DSL + "PluginDependenciesSpecScope"))
write("KOTLIN", "Of `kotlin { … }`, which has the marker of the Kotlin plugin.", {n for n in marked(PLUGIN + "KotlinTopLevelExtension") | {m.name for m in plugin[PLUGIN + "KotlinProjectExtension"].methods if public(m)} if n in ("jvmToolchain", "explicitApi", "explicitApiWarning")})
write("EXTENSIONS", "Extension functions of Gradle's Kotlin DSL.", extension)
write("MEMBERS_WITH_BLOCK", "Those that are methods of a class too, taking a block.", extension & {m.name for m in every if with_block(m)})
write("MEMBERS_WITH_VALUE", "Those that are methods of a class too, taking a string or nothing.", extension & {m.name for m in every if with_value(m)})
write("PROJECT_WITH_BLOCK", "Methods of a project or the settings that take a block.", {m.name for m in project + settings if with_block(m)})
write("PROJECT_WITH_VALUE", "Methods of a project or the settings that take something else.", {m.name for m in project + settings if not with_block(m)})
write("PROJECT_PROPERTIES", "Properties of a project.", properties)
write("PROJECT_VARIABLES", "Properties of a project or the settings that can be set.", mutable([api["org/gradle/api/Project"], api["org/gradle/api/initialization/Settings"]]))
# In `pom { … }` and `descriptor { … }` the same names are `Property` values: the script's blocks tell.
described = re.compile(r"/(MavenPom|IvyModuleDescriptor)")
classes = [c for c in api.values() if c.acc & 1 and not c.name.startswith(DSL) and not described.search(c.name)]
write("VARIABLES", "Properties that can be set, outside of `pom` and `descriptor`.", mutable(classes))
write("CONTAINER", "Methods of a container such as `tasks`: another word with a block there is an element.", {m.name for c in inherited("org/gradle/api/tasks/TaskContainer") + inherited("org/gradle/api/artifacts/ConfigurationContainer") + inherited("org/gradle/api/tasks/SourceSetContainer") for m in c.methods if public(m)} | extension)
write("DEPENDENCIES", "Methods of `dependencies { … }`: another word there is a configuration.", {m.name for m in methods("org/gradle/api/artifacts/dsl/DependencyHandler")})
write("LIBRARY", "Functions of Kotlin's library: extensions, unless a class of Gradle has one of the name, and those of no class.", library | top)
