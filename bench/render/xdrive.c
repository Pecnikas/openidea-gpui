// Replays a scripted input sequence as real X events (XTEST), on an absolute clock, so that
// every variant gets the same events at the same times however slowly it draws.
//   move X Y | down B | up B | wheel up|down N MS | key KEYSYM[+KEYSYM...] | keys KEYSYM N MS
//   type FILE N MS | drag X0 Y0 X1 Y1 STEPS MS | wait MS
#include <X11/Xlib.h>
#include <X11/keysym.h>
#include <X11/extensions/XTest.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static Display *d;
static struct timespec t;
static void tick(double ms) {
    XFlush(d);
    long ns = t.tv_nsec + (long)(ms * 1e6);
    t.tv_sec += ns / 1000000000; t.tv_nsec = ns % 1000000000;
    clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &t, 0);
}
static void press(KeySym s) {
    KeyCode c = XKeysymToKeycode(d, s);
    if (!c) { fprintf(stderr, "no key for %lx\n", s); exit(2); }
    int shift = XKeycodeToKeysym(d, c, 0) != s && XKeycodeToKeysym(d, c, 1) == s;
    KeyCode sh = XKeysymToKeycode(d, XK_Shift_L);
    if (shift) XTestFakeKeyEvent(d, sh, 1, 0);
    XTestFakeKeyEvent(d, c, 1, 0); XTestFakeKeyEvent(d, c, 0, 0);
    if (shift) XTestFakeKeyEvent(d, sh, 0, 0);
}
int main(int argc, char **argv) {
    char line[512], a[256], b[256];
    d = XOpenDisplay(0);
    if (!d) return 1;
    clock_gettime(CLOCK_MONOTONIC, &t);
    while (fgets(line, sizeof line, stdin)) {
        int x, y, n, x1, y1, i; double ms;
        if (line[0] == '#' || line[0] == '\n') continue;
        if (sscanf(line, "wait %lf", &ms) == 1) tick(ms);
        else if (sscanf(line, "move %d %d", &x, &y) == 2) XTestFakeMotionEvent(d, -1, x, y, 0);
        else if (sscanf(line, "down %d", &n) == 1) XTestFakeButtonEvent(d, n, 1, 0);
        else if (sscanf(line, "up %d", &n) == 1) XTestFakeButtonEvent(d, n, 0, 0);
        else if (sscanf(line, "wheel %255s %d %lf", a, &n, &ms) == 3) {
            int btn = strcmp(a, "up") ? 5 : 4;
            while (n--) { XTestFakeButtonEvent(d, btn, 1, 0); XTestFakeButtonEvent(d, btn, 0, 0); tick(ms); }
        } else if (sscanf(line, "drag %d %d %d %d %d %lf", &x, &y, &x1, &y1, &n, &ms) == 6) {
            for (i = 1; i <= n; i++) {
                XTestFakeMotionEvent(d, -1, x + (x1 - x) * i / n, y + (y1 - y) * i / n, 0);
                tick(ms);
            }
        } else if (sscanf(line, "keys %255s %d %lf", a, &n, &ms) == 3) {
            while (n--) { press(XStringToKeysym(a)); tick(ms); }
        } else if (sscanf(line, "type %255s %d %lf", a, &n, &ms) == 3) {
            FILE *f = fopen(a, "r"); int c;
            if (!f) return 3;
            while (n-- && (c = fgetc(f)) != EOF) { press(c == '\n' ? XK_Return : (KeySym)c); tick(ms); }
            fclose(f);
        } else if (sscanf(line, "key %255s", b) == 1) {
            KeyCode k[8]; n = 0;
            for (char *p = strtok(b, "+"); p && n < 8; p = strtok(0, "+"))
                if (!(k[n++] = XKeysymToKeycode(d, XStringToKeysym(p)))) { fprintf(stderr, "bad key %s\n", p); return 2; }
            for (i = 0; i < n; i++) XTestFakeKeyEvent(d, k[i], 1, 0);
            while (i--) XTestFakeKeyEvent(d, k[i], 0, 0);
        } else { fprintf(stderr, "bad line: %s", line); return 2; }
        XFlush(d);
    }
    XSync(d, 0);
    return 0;
}
