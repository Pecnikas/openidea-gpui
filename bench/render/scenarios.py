"""The scripted input of each scenario; positions follow the window size."""
from dataclasses import dataclass, field


@dataclass
class Scenario:
    steps: callable
    before: callable = lambda w, h: ""
    after: callable = lambda w, h: ""
    hints: bool = False

    def script(self, size):
        return self.steps(*map(int, size.split("x")))

    def setup(self, size):
        w, h = map(int, size.split("x"))
        # The pointer over the text, the caret at the start of the file.
        return f"move {w * 6 // 10} {h // 2}\ndown 1\nup 1\nwait 200\nkey Control_L+Home\nwait 400\n" + self.before(w, h)

    def teardown(self, size):
        return self.after(*map(int, size.split("x"))) + "key Escape\nwait 200\n"


WHEEL = lambda w, h: "wheel down 150 33.333\nwheel up 150 33.333\n"
ALL = {
    "idle": Scenario(lambda w, h: "wait 60000\n"),
    "scroll": Scenario(WHEEL),
}
