/* Games: a picture to draw on, keys, the mouse and tones. The page of a
 * program for the browser does the work. */
#ifdef __wasm__
#define PAGE(name, result, ...) __attribute__((import_module("qore"), import_name("game_" #name))) result game_##name(__VA_ARGS__);
#else
/* So that `qore test` can check the rest of a game. */
#define PAGE(name, result, ...) \
    static result game_##name(__VA_ARGS__) { return (result)0; }
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-parameter"
#endif
PAGE(open, int, const char *title, size_t n, double width, double height)
PAGE(next, double, int unused)
PAGE(rect, int, double x, double y, double w, double h, const char *color, size_t n)
PAGE(circle, int, double x, double y, double r, const char *color, size_t n)
PAGE(line, int, double x1, double y1, double x2, double y2, double width, const char *color, size_t n)
PAGE(text, int, const char *words, size_t m, double x, double y, double size, const char *color, size_t n)
PAGE(key, int, const char *name, size_t n, int fresh)
PAGE(mouse, double, int what)
PAGE(beep, int, double pitch, double seconds)
#ifndef __wasm__
#pragma GCC diagnostic pop
#endif

static struct {
    bool open;
    double width, height, seconds;
} game;

static void game_check(AT) {
    if (!game.open) fail_with("call `game::open` first", at);
}

void qore_game_open(STR(title), int64_t width, int64_t height, AT) {
#ifndef __wasm__
    fail_with("games run in the browser: build this one with `qore build <file> --wasm`, and open the page", at);
#endif
    if (width < 1 || height < 1 || width > 8192 || height > 8192) fail_with("a picture is from 1 to 8192 wide and high", at);
    view t = VIEW(title);
    game.open = true, game.width = (double)width, game.height = (double)height;
    game_open(t.p, t.n, game.width, game.height);
}

int64_t qore_game_next(AT) {
    game_check(at);
    fflush(stdout);
    game.seconds = game_next(0);
    return 1;
}

double qore_game_seconds(AT) {
    (void)at;
    return game.seconds;
}

void qore_game_rect(double x, double y, double w, double h, STR(color), AT) {
    game_check(at);
    view c = VIEW(color);
    game_rect(x, y, w, h, c.p, c.n);
}

void qore_game_clear(STR(color), AT) { qore_game_rect(0, 0, game.width, game.height, color, color_is_text, at); }

void qore_game_circle(double x, double y, double r, STR(color), AT) {
    game_check(at);
    view c = VIEW(color);
    game_circle(x, y, r < 0 ? 0 : r, c.p, c.n);
}

void qore_game_line(double x1, double y1, double x2, double y2, double width, STR(color), AT) {
    game_check(at);
    view c = VIEW(color);
    game_line(x1, y1, x2, y2, width, c.p, c.n);
}

void qore_game_text(STR(words), double x, double y, double size, STR(color), AT) {
    game_check(at);
    view w = VIEW(words), c = VIEW(color);
    game_text(w.p, w.n, x, y, size, c.p, c.n);
}

static int64_t game_ask_key(view name, int fresh, AT) {
    static const char *const names[] = {"left", "right", "up", "down", "space", "enter", "escape", "shift"};
    game_check(at);
    bool known = name.n == 1 && ((name.p[0] >= 'a' && name.p[0] <= 'z') || (name.p[0] >= '0' && name.p[0] <= '9'));
    for (size_t i = 0; i < sizeof names / sizeof *names; i++) known |= same(name, (view){names[i], strlen(names[i])});
    if (!known) fail_about("there is no key", name, NULL, at);
    return game_key(name.p, name.n, fresh);
}

int64_t qore_game_key(STR(name), AT) { return game_ask_key(VIEW(name), 0, at); }
int64_t qore_game_pressed(STR(name), AT) { return game_ask_key(VIEW(name), 1, at); }

static double game_ask_mouse(int what, AT) {
    game_check(at);
    return game_mouse(what);
}

double qore_game_mouse_x(AT) { return game_ask_mouse(0, at); }
double qore_game_mouse_y(AT) { return game_ask_mouse(1, at); }
int64_t qore_game_mouse_down(AT) { return game_ask_mouse(2, at) != 0; }
int64_t qore_game_clicked(AT) { return game_ask_mouse(3, at) != 0; }

void qore_game_beep(double pitch, double seconds, AT) {
    game_check(at);
    if (!(pitch >= 20 && pitch <= 20000 && seconds > 0 && seconds <= 10)) fail_with("a tone has a pitch from 20 to 20000 and up to 10 seconds", at);
    game_beep(pitch, seconds);
}
