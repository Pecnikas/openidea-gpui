# Runs ahead of the Python Console's driver (console.py of the web version, unchanged): a
# {"complete": text, "id": n} line on stdin is answered with a \x1e{"completions": ...} line and
# never reaches the driver. Completion reads the console's names without running code: attributes
# are read statically, and `Name().` completes the attributes of the class `Name`.
import builtins as _oi_builtins
import inspect as _oi_inspect
import json as _oi_json
import keyword as _oi_keyword
import re as _oi_re
import sys as _oi_sys
import types as _oi_types

_OI_TOKEN = _oi_re.compile(r"((?:[A-Za-z_]\w*(?:\(\))?\.)*)([A-Za-z_]\w*)?$")
_OI_LIMIT = 200


def _oi_kind(value):
    if issubclass(type(value), type):
        return "class"
    if isinstance(value, _oi_types.ModuleType):
        return "module"
    if isinstance(value, (classmethod, staticmethod)) or callable(value):
        return "function"
    return "variable"


def _oi_lookup(chain):
    """The object `a.b().c.` names, read statically; None when it can't be known without running code."""
    names = globals().get("namespace") or {}
    value = None
    for i, part in enumerate(chain.split(".")):
        call = part.endswith("()")
        name = part[:-2] if call else part
        if i == 0:
            if name in names:
                value = names[name]
            elif hasattr(_oi_builtins, name):
                value = getattr(_oi_builtins, name)
            else:
                return None
        else:
            try:
                value = _oi_inspect.getattr_static(value, name)
            except AttributeError:
                return None
        # A class called gives an instance of it: its attributes are the class's.
        if call and not issubclass(type(value), type):
            return None
    return value


def _oi_names(value):
    """The attribute names of `value` from the class dicts and the instance dict; `dir()` would call its `__dir__`."""
    cls = value if issubclass(type(value), type) else type(value)
    names = set()
    for base in cls.__mro__:
        names.update(base.__dict__)
    if not issubclass(type(value), type):
        try:
            names.update(object.__getattribute__(value, "__dict__"))
        except AttributeError:
            pass
    return sorted(names)


def _oi_complete(text):
    found = _OI_TOKEN.search(text)
    chain, prefix = found.group(1), found.group(2) or ""
    items = {}
    if chain:
        value = _oi_lookup(chain[:-1])
        if value is None:
            return prefix, []
        for name in _oi_names(value):
            if name.startswith(prefix) and (prefix.startswith("_") or not name.startswith("_")):
                try:
                    items[name] = _oi_kind(_oi_inspect.getattr_static(value, name))
                except AttributeError:
                    items[name] = "variable"
    elif prefix:
        names = globals().get("namespace") or {}
        for name, value in list(names.items()) + [(n, getattr(_oi_builtins, n)) for n in dir(_oi_builtins)]:
            if name.startswith(prefix) and (prefix.startswith("_") or not name.startswith("_")):
                items.setdefault(name, _oi_kind(value))
        for word in _oi_keyword.kwlist:
            if word.startswith(prefix):
                items.setdefault(word, "keyword")
    rows = sorted(items.items(), key=lambda item: (item[0].lower(), item[0]))[:_OI_LIMIT]
    return prefix, [{"name": name, "kind": kind} for name, kind in rows]


class _OiStdin:
    """Stdin with the completion requests taken out; the code's own reads see the rest."""

    def __init__(self, stream):
        self._stream = stream

    def readline(self, *args):
        while True:
            line = self._stream.readline(*args)
            if not line.startswith('{"complete"'):
                return line
            try:
                request = _oi_json.loads(line)
                prefix, items = _oi_complete(request["complete"])
                reply = {"id": request.get("id"), "prefix": prefix, "items": items}
            except Exception:
                reply = {"id": None, "prefix": "", "items": []}
            _oi_sys.stdout.flush()
            _oi_sys.__stdout__.write("\x1e" + _oi_json.dumps({"completions": reply}) + "\n")
            _oi_sys.__stdout__.flush()

    def __iter__(self):
        return iter(self.readline, "")

    def __getattr__(self, name):
        return getattr(self._stream, name)


_oi_sys.stdin = _OiStdin(_oi_sys.stdin)
