// Records every raw DAMAGE rectangle of the window WINDOW until SIGTERM, then writes
// "monotonic_ns x y w h" lines to OUT. Rectangles are kept in memory so that writing costs nothing while timing.
#include <X11/Xlib.h>
#include <X11/extensions/Xdamage.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static volatile sig_atomic_t stop;
static void quit(int s) { (void)s; stop = 1; }
static int ignore(Display *d, XErrorEvent *e) { (void)d; (void)e; return 0; }
int main(int argc, char **argv) {
    if (argc != 3) return 2;
    int ev, err; size_t n = 0, cap = 1 << 20;
    struct rec { long long t; short x, y; unsigned short w, h; } *r = malloc(cap * sizeof *r);
    Display *d = XOpenDisplay(0);
    if (!d || !XDamageQueryExtension(d, &ev, &err)) return 1;
    XSetErrorHandler(ignore);
    XDamageCreate(d, strtoul(argv[1], 0, 0), XDamageReportRawRectangles);
    XFlush(d);
    signal(SIGTERM, quit); signal(SIGINT, quit);
    struct pollfd p = { ConnectionNumber(d), POLLIN, 0 };
    while (!stop) {
        while (XPending(d)) {
            XEvent e; XNextEvent(d, &e);
            if (e.type != ev + XDamageNotify || n == cap) continue;
            XDamageNotifyEvent *x = (void *)&e; struct timespec t;
            clock_gettime(CLOCK_MONOTONIC, &t);
            r[n++] = (struct rec){ t.tv_sec * 1000000000LL + t.tv_nsec, x->area.x, x->area.y, x->area.width, x->area.height };
        }
        poll(&p, 1, 100);
    }
    FILE *f = fopen(argv[2], "w");
    for (size_t i = 0; i < n; i++) fprintf(f, "%lld %d %d %u %u\n", r[i].t, r[i].x, r[i].y, r[i].w, r[i].h);
    return fclose(f);
}
