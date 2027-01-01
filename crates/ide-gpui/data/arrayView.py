"""What the debugger shows of arrays, data frames and tensors. Runs in the program being debugged: it imports nothing the
program has not imported itself, and changes nothing."""


def _dtype(v):
    try:
        kind = getattr(v, "dtype", None)
        return "" if kind is None or callable(kind) else str(kind).replace("torch.", "")
    except Exception:
        return ""


def _shape(v):
    return [int(n) for n in v.shape]


def summary(v):
    """`(3, 4) float64`, with the device of a tensor that is not in main memory."""
    try:
        text = "(" + ", ".join(map(str, _shape(v))) + ("," if len(v.shape) == 1 else "") + ")"
        device = str(getattr(v, "device", "cpu"))
        words = [text, _dtype(v), "" if device == "cpu" else device]
        if getattr(v, "requires_grad", False) is True:
            words.append("grad")
        return " ".join(w for w in words if w)
    except Exception:
        return ""


def summaries(*values):
    return [summary(v) for v in values]


def _text(x):
    if x is None:
        return None
    try:
        text = str(x)
    except Exception as e:
        text = "<%s>" % type(e).__name__
    return text if len(text) <= 300 else text[:300] + "\u2026"


def _frame(v, row, rows, col, cols):
    names = list(v.columns)
    shown = names[col : col + cols]
    if hasattr(v, "iloc"):
        part = v.iloc[row : row + rows, col : col + cols]
        kinds = [str(k) for k in part.dtypes]
        index = [_text(i) for i in part.index]
        columns = [list(part.iloc[:, i]) for i in range(len(shown))]
    else:
        part = v[:, col : col + cols].slice(row, rows)
        kinds = [str(k) for k in part.dtypes]
        index = None
        columns = [list(part.to_series(i)) for i in range(len(shown))]
    body = [[_text(x) for x in line] for line in zip(*columns)]
    return [_text(n) for n in shown], kinds, index, body, len(names)


def _plain(part):
    """The numbers of a tensor as an array or lists, in main memory."""
    if hasattr(part, "detach"):
        part = part.detach()
        if getattr(part, "layout", None) is not None and "strided" not in str(part.layout):
            raise TypeError("a sparse tensor has no table")
        part = part.cpu()
        if hasattr(part, "resolve_conj"):
            part = part.resolve_conj().resolve_neg()
        try:
            return part.numpy()
        except Exception:
            return part.tolist()
    return part


def table(v, at, row, rows, col, cols):
    """A part of the value as rows of text: `at` chooses the indexes of all dimensions but the last two."""
    shape = _shape(v)
    out = {"type": type(v).__name__, "shape": shape, "summary": summary(v), "at": [], "kinds": None, "index": None, "names": None}
    out["kind"] = _dtype(v)
    if hasattr(v, "columns"):
        out["rows"] = shape[0]
        out["names"], out["kinds"], out["index"], out["body"], out["columns"] = _frame(v, row, rows, col, cols)
        return out
    if hasattr(v, "iloc"):
        part = v.iloc[row : row + rows]
        out["names"], out["kinds"] = [_text(v.name) or ""], [str(v.dtype)]
        out["index"] = [_text(i) for i in part.index]
        out["body"], out["rows"], out["columns"] = [[_text(x)] for x in part], shape[0], 1
        return out
    fields = getattr(getattr(v, "dtype", None), "names", None)
    at = [min(max(int(i), 0), max(n - 1, 0)) for i, n in zip(list(at) + [0] * len(shape), shape[:-2])]
    if fields and len(shape) == 1:
        part = v[row : row + rows]
        out["names"] = list(fields)[col : col + cols]
        out["body"] = [[_text(x[f]) for f in out["names"]] for x in part]
        out["rows"], out["columns"] = shape[0], len(fields)
        return out
    if 0 in shape[:-2]:
        part, out["rows"], out["columns"] = [], 0, shape[-1]
    elif len(shape) == 0:
        part, out["rows"], out["columns"] = [[_plain(v).tolist() if hasattr(_plain(v), "tolist") else _plain(v)]], 1, 1
    elif len(shape) == 1:
        part, out["rows"], out["columns"] = [[x] for x in _plain(v[row : row + rows])], shape[0], 1
    else:
        part = _plain(v[tuple(at) + (slice(row, row + rows), slice(col, col + cols))])
        out["rows"], out["columns"] = shape[-2], shape[-1]
    out["at"] = at
    out["body"] = [[_text(x) for x in line] for line in part]
    return out


def answer(f, *args):
    """What `f` gives as JSON in base64: text that no quoting or shortening of the debugger touches."""
    import base64
    import json

    try:
        out = f(*args)
    except Exception as e:
        out = {"error": "%s: %s" % (type(e).__name__, e)}
    return base64.b64encode(json.dumps(out).encode("ascii")).decode("ascii")
