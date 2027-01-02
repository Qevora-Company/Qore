/* What needs no system at all: a small classifier that learns from examples,
 * and mathematics. */

static void put_line(buf *b, const char *s) { put(b, s, strlen(s)); }

static view seen_as(const buf *b) { return (view){b->n ? b->p : "", b->n}; }

/* ----- learning from examples -----
 *
 * Multinomial naive Bayes over words and pairs of neighbors: it counts how
 * often each label had them. It is quick, exact to repeat, and works from a
 * handful of examples on. One for the whole program. */

typedef struct {
    uint64_t word;
    uint32_t label; /* 0 for all labels together */
    uint32_t count; /* 0 if the slot is empty */
} ai_count;

static struct {
    struct {
        char *name;
        int64_t examples, words;
    } *labels; /* label 1 is the first */
    size_t label_count;
    ai_count *counts;
    size_t used, slots, words;
    int64_t examples;
} learned;
QORE_LOCAL double ai_certain;

static ai_count *count_slot(uint64_t word, uint32_t label) {
    uint64_t h = (word ^ label * 0x9E3779B97F4A7C15u) * 0xff51afd7ed558ccdu;
    size_t i = (size_t)(h ^ h >> 32) & (learned.slots - 1);
    while (learned.counts[i].count && (learned.counts[i].word != word || learned.counts[i].label != label)) i = (i + 1) & (learned.slots - 1);
    return &learned.counts[i];
}

static void count_word(uint64_t word, uint32_t label, uint32_t more) {
    if (learned.used * 2 >= learned.slots) {
        ai_count *old = learned.counts;
        size_t n = learned.slots;
        learned.slots = n ? n * 2 : 1024;
        learned.counts = must(calloc(learned.slots, sizeof *old));
        for (size_t i = 0; i < n; i++) {
            if (old[i].count) *count_slot(old[i].word, old[i].label) = old[i];
        }
        free(old);
    }
    ai_count *c = count_slot(word, label);
    if (!c->count) {
        *c = (ai_count){word, label, 0};
        learned.used++;
        if (!label) learned.words++;
    }
    c->count = c->count > UINT32_MAX - more ? UINT32_MAX : c->count + more;
}

/* The next word of `v`, as a number, without regard to big and small letters.
 * Every letter outside of ASCII belongs to a word, except common signs. */
static bool next_word(view *v, uint64_t *word) {
    uint64_t h = 0xcbf29ce484222325u;
    bool any = false;
    while (v->n) {
        unsigned char c = (unsigned char)lower_char(v->p[0]), d = v->n > 1 ? (unsigned char)v->p[1] : 0;
        size_t sign = 0;
        if (c < 0x80) sign = !((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9'));
        else if (c == 0xD8 && (d == 0x8C || d == 0x9B || d == 0x9F)) sign = 2; /* Arabic comma, semicolon, question mark */
        else if (c == 0xC2 && v->n > 1) sign = 2;                              /* signs of Latin 1 */
        else if (v->n > 2 && ((c == 0xE2 && d == 0x80) || (c == 0xE3 && d == 0x80))) sign = 3; /* quotes and dashes */
        if (sign && any) break;
        if (!sign) h = (h ^ c) * 0x100000001b3u, any = true;
        v->p += sign ? sign : 1, v->n -= sign ? sign : 1;
    }
    *word = h;
    return any;
}

static uint64_t pair_of(uint64_t a, uint64_t b) { return (a * 0xbf58476d1ce4e5b9u ^ b) * 0x94d049bb133111ebu + 1; }

static uint32_t label_number(view name, bool make) {
    for (size_t i = 0; i < learned.label_count; i++) {
        if (same(name, (view){learned.labels[i].name, strlen(learned.labels[i].name)})) return (uint32_t)i + 1;
    }
    if (!make) return 0;
    learned.labels = must(realloc(learned.labels, (learned.label_count + 1) * sizeof *learned.labels));
    learned.labels[learned.label_count].name = c_string(name);
    learned.labels[learned.label_count].examples = learned.labels[learned.label_count].words = 0;
    return (uint32_t)++learned.label_count;
}

static void learn_word(uint64_t word, uint32_t label, uint32_t count) {
    count_word(word, 0, count);
    count_word(word, label, count);
    learned.labels[label - 1].words += count;
}

void qore_ai_teach(STR(example), STR(label), AT) {
    view name = VIEW(label), v = VIEW(example);
    if (!name.n || memchr(name.p, 0, name.n) || memchr(name.p, '\n', name.n)) fail_with("a label is one line of text", at);
    os_lock();
    uint32_t n = label_number(name, true);
    learned.labels[n - 1].examples++;
    learned.examples++;
    uint64_t word, before = 0;
    for (bool first = true; next_word(&v, &word); first = false) {
        learn_word(word, n, 1);
        if (!first) learn_word(pair_of(before, word), n, 1);
        before = word;
    }
    os_unlock();
}

static void weigh(double *scores, uint64_t word) {
    if (!learned.slots || !count_slot(word, 0)->count) return; /* never seen: says nothing */
    for (size_t i = 0; i < learned.label_count; i++) {
        double times = count_slot(word, (uint32_t)i + 1)->count;
        scores[i] += log((times + 1) / ((double)learned.labels[i].words + (double)learned.words));
    }
}

qore_heap *qore_ai_guess(STR(example), AT) {
    view v = VIEW(example);
    ai_certain = 0;
    os_lock();
    if (!learned.label_count) {
        os_unlock();
        return new_text(LIT(""), at);
    }
    double *scores = must(malloc(learned.label_count * sizeof *scores));
    for (size_t i = 0; i < learned.label_count; i++) scores[i] = log((double)learned.labels[i].examples / (double)learned.examples);
    uint64_t word, before = 0;
    for (bool first = true; next_word(&v, &word); first = false) {
        weigh(scores, word);
        if (!first) weigh(scores, pair_of(before, word));
        before = word;
    }
    size_t best = 0;
    for (size_t i = 1; i < learned.label_count; i++) {
        if (scores[i] > scores[best]) best = i;
    }
    double all = 0;
    for (size_t i = 0; i < learned.label_count; i++) all += exp(scores[i] - scores[best]);
    ai_certain = 1 / all;
    free(scores);
    qore_heap *out = new_text((view){learned.labels[best].name, strlen(learned.labels[best].name)}, at);
    os_unlock();
    return out;
}

double qore_ai_sure(AT) {
    (void)at;
    return ai_certain;
}

int64_t qore_ai_save(STR(path), AT) {
    buf out = {0};
    os_lock();
    put_line(&out, "qore-ai 1\n");
    for (size_t i = 0; i < learned.label_count; i++) {
        put_line(&out, "L "), put_int(&out, learned.labels[i].examples), put(&out, " ", 1);
        put_line(&out, learned.labels[i].name), put(&out, "\n", 1);
    }
    for (size_t i = 0; i < learned.slots; i++) {
        ai_count c = learned.counts[i];
        if (!c.count || !c.label) continue;
        put_line(&out, "W "), put_int(&out, c.label), put(&out, " ", 1), put_int(&out, c.count), put(&out, " ", 1);
        put_int(&out, (int64_t)c.word), put(&out, "\n", 1);
    }
    os_unlock();
    int64_t fine = write_file(VIEW(path), seen_as(&out), "wb", at);
    free(out.p);
    return fine;
}

static void unlearn(void) {
    for (size_t i = 0; i < learned.label_count; i++) free(learned.labels[i].name);
    free(learned.labels), free(learned.counts);
    memset(&learned, 0, sizeof learned);
}

static view take_until(view *v, char stop) {
    const char *end = v->n ? memchr(v->p, stop, v->n) : NULL;
    view out = {v->p, end ? (size_t)(end - v->p) : v->n};
    *v = end ? (view){end + 1, v->n - out.n - 1} : (view){"", 0};
    return out;
}

int64_t qore_ai_load(STR(path), AT) {
    char *p = path_string(VIEW(path), at);
    buf content = {0};
    bool fine = read_file(p, &content);
    free(p);
    view all = seen_as(&content);
    fine = fine && same(take_until(&all, '\n'), LIT("qore-ai 1"));
    os_lock();
    if (fine) unlearn();
    while (fine && all.n) {
        view line = take_until(&all, '\n'), kind = take_until(&line, ' '), first = take_until(&line, ' ');
        int64_t a, count, word;
        fine = parse_int(first, &a) && a > 0 && a < UINT32_MAX;
        if (fine && same(kind, LIT("L"))) {
            fine = line.n && !memchr(line.p, 0, line.n) && !label_number(line, false);
            if (fine) {
                uint32_t n = label_number(line, true); /* moves the labels */
                learned.labels[n - 1].examples = a, learned.examples += a;
            }
        } else if (fine) {
            fine = same(kind, LIT("W")) && (uint64_t)a <= learned.label_count && parse_int(take_until(&line, ' '), &count) && count > 0 &&
                   count <= UINT32_MAX && parse_int(line, &word);
            if (fine) learn_word((uint64_t)word, (uint32_t)a, (uint32_t)count);
        }
        if (!fine) unlearn(); /* half of it would guess wrong */
    }
    os_unlock();
    free(content.p);
    return fine;
}

/* ----- mathematics ----- */

#define MATH(name, call)                         \
    double qore_math_##name(double x, AT) {      \
        (void)at;                                \
        return call;                             \
    }
MATH(sin, sin(x))
MATH(cos, cos(x))
MATH(tan, tan(x))
MATH(exp, exp(x))
MATH(log, log(x))
MATH(floor, floor(x))
MATH(ceil, ceil(x))
MATH(round, round(x))

double qore_math_atan2(double y, double x, AT) {
    (void)at;
    return atan2(y, x);
}

double qore_math_pow(double base, double exponent, AT) {
    (void)at;
    return pow(base, exponent);
}

double qore_math_pi(AT) {
    (void)at;
    return 3.14159265358979323846;
}
