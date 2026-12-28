"""The scripted input of each scenario. Positions follow the window size and the scale 1 layout."""
from dataclasses import dataclass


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


TICK = 33.333  # one wheel step each 33 ms


def wheel(w, h):
    return f"wheel down 150 {TICK}\nwheel up 150 {TICK}\n"


def scrollbar(w, h):
    x, top, bottom = w - 51, 97, 97 + (h - 200) // 4
    return (f"move {x} {top}\nwait 100\ndown 1\nwait 50\ndrag {x} {top} {x} {bottom} 120 16.667\n"
            f"drag {x} {bottom} {x} {top} 120 16.667\nup 1\n")


def resize(w, h):
    y = h // 2
    return (f"move 300 {y}\nwait 100\ndown 1\nwait 50\ndrag 300 {y} 500 {y} 120 16.667\n"
            f"drag 500 {y} 300 {y} 120 16.667\nup 1\nmove {w * 6 // 10} {y}\n")


def completion(w, h):
    """Typing opens the list, the arrows move through it, Escape closes it."""
    return "type @DIR/item.txt 4 100\nwait 800\nkeys Down 40 50\nkeys Up 20 50\nkey Escape\nwait 200\nkeys BackSpace 4 50\nwait 200\n" * 2


ALL = {
    "idle": Scenario(lambda w, h: "wait 60000\n"),
    "scroll": Scenario(wheel),
    "scrollbar": Scenario(scrollbar),
    "resize": Scenario(resize),
    # 300 characters into an empty line of the file, 20 a second.
    "typing": Scenario(lambda w, h: "type @DIR/typed.txt 300 50\n",
                       lambda w, h: "keys Down 1 100\nkey Return\nwait 200\n"),
    "scroll-hints": Scenario(wheel, lambda w, h: "key Control_L+a\nwait 500\n", hints=True),
    "completion": Scenario(completion, lambda w, h: "keys Down 1 100\nkey Return\nwait 200\n", hints=True),
}
