# The Python Console's driver. Reads one JSON request per stdin line ({"code": ...} or
# {"file": ...}), runs it in IPython when installed and enabled (OPENIDEA_CONSOLE_IPYTHON is not
# "0"), else in a plain namespace, and after each run writes a record-separator line
# (\x1e + JSON) with the console's variables. Between runs a
# {"complete": ...} line asks the prelude (`pyconsole.py`) for completions.
import json
import os
import reprlib
import signal
import sys
import textwrap
import tokenize
import types

RS = "\x1e"
# In a container (`docker compose run` has no `--init`) the driver is PID 1, which ignores
# SIGTERM without a handler: Stop would wait for docker's SIGKILL after 10 s.
signal.signal(signal.SIGTERM, lambda *_: os._exit(128 + signal.SIGTERM))
_out = sys.stdout
_repr = reprlib.Repr()
_repr.maxstring = _repr.maxother = 200
_hidden = set()


def _send(message):
    sys.stdout.flush()
    sys.stderr.flush()
    _out.write(RS + json.dumps(message) + "\n")
    _out.flush()


def _variables(namespace):
    rows = []
    for name, value in list(namespace.items()):
        if name.startswith("_") or name in _hidden or isinstance(value, types.ModuleType):
            continue
        if name in _auto and _auto[name] is value:
            continue
        try:
            text = _repr.repr(value)
        except Exception as error:  # a broken __repr__ must not break the console
            text = "<repr failed: %s>" % type(error).__name__
        rows.append({"name": name, "type": type(value).__name__, "value": text})
    rows.sort(key=lambda row: row["name"])
    return rows


_ipython = os.environ.get("OPENIDEA_CONSOLE_IPYTHON", "1") != "0"
if _ipython:
    try:
        from IPython.core.interactiveshell import InteractiveShell
        import IPython

        _shell = InteractiveShell.instance(colors="Neutral")  # readable on light and dark themes
        namespace = _shell.user_ns
        _hidden = set(_shell.user_ns_hidden)  # what IPython put there itself (%who hides it too)
        flavour = "IPython " + IPython.__version__
        # exit() / quit() ask the shell to end, which only the terminal shell implements.
        _shell.ask_exit = lambda: setattr(_shell, "exit_now", True)

        def run(code):
            _shell.run_cell(code, store_history=True)
            return _shell.exit_now

    except ImportError:
        _ipython = False

if not _ipython:
    import ast
    import code as _code

    # The console's own __main__, so its classes pickle and `import __main__` sees its names.
    _main = types.ModuleType("__main__")
    sys.modules["__main__"] = _main
    namespace = _main.__dict__
    _console = _code.InteractiveInterpreter(namespace)
    flavour = None

    def run(code):
        # Like a notebook cell: a trailing expression prints its value, as at the >>> prompt.
        try:
            tree = ast.parse(code, "<console>")
        except (SyntaxError, ValueError, OverflowError):
            _console.showsyntaxerror("<console>")
            return
        last = tree.body[-1:] if tree.body and isinstance(tree.body[-1], ast.Expr) else []
        body = tree.body[: len(tree.body) - len(last)]
        try:
            exec(compile(ast.Module(body=body, type_ignores=[]), "<console>", "exec"), namespace)
            if last:
                exec(compile(ast.Interactive(body=last), "<console>", "single"), namespace)
        except SystemExit:
            raise
        except BaseException:
            _console.showtraceback()


def run_file(path):
    """Runs `path` as a script in the console's namespace, like `python path`."""
    previous_argv = sys.argv
    previous_path = sys.path[:]
    try:
        with tokenize.open(path) as file:  # honours PEP 263 coding cookies and BOMs
            source = file.read()
        code = compile(source, path, "exec")
        # As `python path`: the script is __main__, with __file__ and its folder first on sys.path.
        sys.argv = [path]
        sys.path.insert(0, os.path.dirname(os.path.abspath(path)))
        namespace["__name__"] = "__main__"
        namespace["__file__"] = path  # kept with the script's globals, which stay in the console
        exec(code, namespace)
    finally:
        sys.argv = previous_argv
        sys.path[:] = previous_path


ready = {"version": sys.version.split()[0], "ipython": flavour}
# Names `manage.py shell` imports, hidden from the variables while they keep their value.
_auto = {}
# A Django project (PyCharm's Django Console): set Django up and import what `manage.py shell` does.
if os.environ.get("OPENIDEA_DJANGO_DIR"):
    if os.environ["OPENIDEA_DJANGO_DIR"] not in sys.path:
        sys.path.insert(0, os.environ["OPENIDEA_DJANGO_DIR"])  # where manage.py imports the settings from
    if not os.environ.get("DJANGO_SETTINGS_MODULE") and os.environ.get("OPENIDEA_DJANGO_SETTINGS"):
        os.environ["DJANGO_SETTINGS_MODULE"] = os.environ["OPENIDEA_DJANGO_SETTINGS"]  # as manage.py: the environment's wins
_django_setup = False
if os.environ.get("OPENIDEA_DJANGO_DIR") and os.environ.get("DJANGO_SETTINGS_MODULE"):
    _django_setup = True
    try:
        import django

        django.setup()
        ready["django"] = django.get_version()
        try:
            from django.core.management.commands.shell import Command

            # Django 5.2+: the models; 6.0+ also settings, timezone, models, functions…
            _auto = Command().get_namespace()
        except Exception:
            pass
        namespace.update(_auto)
    except Exception:
        import traceback

        traceback.print_exc()

def _flask_app(spec):
    """The Flask application named by `spec` (`module:attribute` or `module:factory()`)."""
    import importlib

    # FLASK_APP may name a file as well: `app.py`, `src/app.py:create_app()`.
    module_name, _, target = spec.strip().partition(":")
    if module_name.endswith(".py"):
        module_name = os.path.normpath(module_name[:-3])
        if os.path.isabs(module_name):
            module_name = os.path.relpath(module_name)
        module_name = module_name.replace(os.sep, ".")
        if module_name.endswith(".__init__"):
            module_name = module_name[: -len(".__init__")]
    factory = target.endswith("()")
    if factory:
        target = target[:-2]
    app = importlib.import_module(module_name)
    if not target:  # as `flask` looks for it: an app under a usual name, else a factory
        target = next((n for n in ("app", "application") if hasattr(app, n)), None)
        if target is None:
            target = next((n for n in ("create_app", "make_app") if hasattr(app, n)), "app")
            factory = target != "app"
    for name in target.split("."):
        app = getattr(app, name)
    if factory:
        app = app()
    if not hasattr(app, "app_context"):
        raise TypeError("%r is not a Flask application" % spec)
    return app


# A Flask project (PyCharm's Flask Console): push an application context so current_app, g, url_for
# and the app's configuration work in the console. OPENIDEA_FLASK_APP is set only when the IDE found
# a Flask app in the project (an inherited FLASK_APP alone does not start Flask setup); when the
# environment sets FLASK_APP, it names the app to use. Skipped when Django was set up.
_flask_spec = os.environ.get("OPENIDEA_FLASK_APP")
if _flask_spec and not _django_setup:
    try:
        _flask = _flask_app(os.environ.get("FLASK_APP") or _flask_spec)
        _flask_ctx = _flask.app_context()  # kept alive for the whole session
        _flask_ctx.push()
        namespace["app"] = _flask
        _auto["app"] = _flask  # hidden from the variables while it keeps its value
        try:
            import importlib.metadata

            ready["flask"] = importlib.metadata.version("flask")
        except Exception:
            ready["flask"] = getattr(_flask, "name", None) or "Flask"
    except Exception:
        import traceback

        traceback.print_exc()

_send({"ready": ready})
while True:
    line = sys.stdin.readline()
    if not line:
        break
    try:
        request = json.loads(line)
    except ValueError:
        request = None
    if isinstance(request, dict) and "complete" in request:
        _oi_answer(request)
        continue
    if not isinstance(request, dict) or not (
        isinstance(request.get("code"), str) or isinstance(request.get("file"), str)
    ):
        continue  # input typed while code ran that nothing read
    try:
        if isinstance(request.get("file"), str):
            run_file(request["file"])
        elif run(textwrap.dedent(request["code"])):
            break
    except SystemExit:
        raise  # the console ends with the code's exit status
    except BaseException:
        import traceback

        traceback.print_exc()
    _send({"done": {"variables": _variables(namespace)}})
