/* AI: questions and talks with a language model over HTTP, tools that it may
 * ask the program to use, and a small classifier that learns from examples
 * without any server. */

static void put_json(buf *b, view v, AT) {
    qore_heap *h = new_text(v, at), *out = heap_create(1, at);
    qore__json_text(h, 1, out, at);
    put(b, out->data, out->len);
    qore_heap_drop(h);
    qore_heap_drop(out);
}

static void put_line(buf *b, const char *s) { put(b, s, strlen(s)); }

static view seen_as(const buf *b) { return (view){b->n ? b->p : "", b->n}; }

/* The text at a path, without its quotes. Empty if it is no text. */
static buf json_words(view document, view path) {
    buf out = {0};
    view v = json_at(document, path, NULL);
    if (v.p && v.p[0] == '"') json_unescape(&out, (view){v.p + 1, v.n - 2});
    return out;
}

/* ----- which AI ----- */

/* One for the whole program, so that tasks use what the program chose. */
static struct {
    buf server, model, key;
    bool chosen;
} brain;

static view variable(const char *name) {
    const char *s = getenv(name);
    return s ? trimmed((view){s, strlen(s)}) : (view){"", 0};
}

static bool starts(view v, const char *with) {
    size_t n = strlen(with);
    return v.n >= n && !memcmp(v.p, with, n);
}

void qore_ai_connect(STR(server), STR(model), STR(key), AT) {
    view s = trimmed(VIEW(server)), m = trimmed(VIEW(model)), k = trimmed(VIEW(key));
    if (!starts(s, "http://") && !starts(s, "https://")) fail_with("the address of an AI starts with http:// or https://", at);
    if ((k.n && (memchr(k.p, '\n', k.n) || memchr(k.p, '\r', k.n))) || memchr(s.p, '\n', s.n)) fail_with("an address or key is a single line", at);
    while (s.n && s.p[s.n - 1] == '/') s.n--;
    os_lock();
    brain.server.n = brain.model.n = brain.key.n = 0;
    put_view(&brain.server, s), put_view(&brain.model, m), put_view(&brain.key, k);
    brain.chosen = true;
    os_unlock();
}

/* This computer, where nobody in between can read the key. */
static bool is_local(view server) {
    static const char *const names[] = {"http://localhost", "http://127.0.0.1", "http://[::1]"};
    for (size_t i = 0; i < 3; i++) {
        size_t n = strlen(names[i]);
        if (starts(server, names[i]) && (server.n == n || server.p[n] == ':' || server.p[n] == '/')) return true;
    }
    return false;
}

/* What `ai::connect` or the variables AI_URL, AI_MODEL and AI_KEY say. */
static void find_brain(buf *server, buf *model, buf *key) {
    os_lock();
    if (brain.chosen) {
        put_view(server, seen_as(&brain.server)), put_view(model, seen_as(&brain.model)), put_view(key, seen_as(&brain.key));
    } else {
        view s = variable("AI_URL"), m = variable("AI_MODEL"), k = variable("AI_KEY");
        bool veyra = !s.n && starts(k, "qv_");
        while (s.n && s.p[s.n - 1] == '/') s.n--;
        /* Ollama runs free models on the person's own computer. */
        if (!s.n) s = veyra ? LIT("https://qevora-veyra.boykamel8989.workers.dev/v1") : LIT("http://localhost:11434/v1");
        if (!m.n && veyra) m = LIT("veyra-kestrel");
        put_view(server, s), put_view(model, m), put_view(key, k);
    }
    os_unlock();
}

/* ----- requests ----- */

/* The talk of this task. */
QORE_LOCAL struct {
    buf role, tools, messages, answer, problem;
    int64_t tokens, steps, most;
    /* The last message of the model, while it waits for results of tools. */
    buf reply, name, id, input;
    int64_t call, calls;
    bool open;    /* the program is looking at a call */
    bool waiting; /* the model has to speak next */
} ai;

static void ai_fail(const char *why) {
    ai.problem.n = 0;
    put_line(&ai.problem, why);
}

static qore_heap *ai_http(const char *method, view server, const char *path, view key, view body, AT) {
    buf url = {0}, headers = {0};
    put_view(&url, server), put_line(&url, path);
    put_line(&headers, "Content-Type: application/json");
    if (key.n) put_line(&headers, "\nAuthorization: Bearer "), put_view(&headers, key);
    qore_heap *way = new_text((view){method, strlen(method)}, at), *u = text_from(&url, at), *h = text_from(&headers, at);
    qore_heap *b = new_text(body, at), *got = qore_http_send(way, 1, u, 1, h, 1, b, 1, at);
    qore_heap_drop(way), qore_heap_drop(u), qore_heap_drop(h), qore_heap_drop(b);
    return got;
}

/* Ask for the next message. `messages` are JSON objects with commas between.
 * False with the reason in `ai.problem`. */
static bool ai_request(view messages, view tools, buf *reply, AT) {
    buf server = {0}, model = {0}, key = {0}, body = {0};
    find_brain(&server, &model, &key);
    ai.problem.n = reply->n = 0;
    bool fine = false;
    if (key.n && !starts(seen_as(&server), "https://") && !is_local(seen_as(&server))) {
        ai_fail("a key is only sent over https://");
        goto end;
    }
    if (!model.n && is_local(seen_as(&server))) {
        /* A local server tells which models it has. */
        qore_heap *list = ai_http("GET", seen_as(&server), "/models", seen_as(&key), LIT(""), at);
        buf first = json_words((view){list->len ? (const char *)list->data : "", list->len}, LIT("data.0.id"));
        put_view(&model, seen_as(&first));
        free(first.p);
        qore_heap_drop(list);
        if (!model.n) {
            ai_fail(http_status ? "the AI on this computer has no model yet"
                                : "no AI was found: start Ollama on this computer, or set AI_URL, AI_MODEL and AI_KEY");
            goto end;
        }
    }
    if (!model.n) {
        ai_fail("say which model to use, with ai::connect or AI_MODEL");
        goto end;
    }
    put_line(&body, "{\"model\":"), put_json(&body, seen_as(&model), at);
    put_line(&body, ",\"stream\":false,\"messages\":["), put_view(&body, messages), put_line(&body, "]");
    if (tools.n) put_line(&body, ",\"tools\":["), put_view(&body, tools), put_line(&body, "]");
    put_line(&body, "}");
    for (int tries = 0;; tries++) {
        qore_heap *got = ai_http("POST", seen_as(&server), "/chat/completions", seen_as(&key), seen_as(&body), at);
        put(reply, got->data, got->len);
        qore_heap_drop(got);
        /* Busy, or broken for a moment. */
        bool again = http_status == 429 || http_status == 500 || (http_status >= 502 && http_status <= 504) || http_status == 529;
        if (!again || tries == 3) break;
        reply->n = 0;
        rest(500 << tries);
    }
    view answer = seen_as(reply);
    if (!http_status) {
        ai.problem.n = 0;
        put_line(&ai.problem, "the AI could not be reached: "), put_view(&ai.problem, seen_as(&http_problem));
    } else if (http_status != 200 || json_at(answer, LIT("choices.0.message"), NULL).n < 2) {
        buf why = json_words(answer, LIT("error.message"));
        if (!why.n) free(why.p), why = json_words(answer, LIT("error"));
        put_line(&ai.problem, "the AI answered with status "), put_int(&ai.problem, http_status);
        if (why.n) put_line(&ai.problem, ": "), put_view(&ai.problem, seen_as(&why));
        free(why.p);
    } else {
        int64_t used;
        if (parse_int(json_at(answer, LIT("usage.total_tokens"), NULL), &used) && used > 0 && used < INT32_MAX) ai.tokens += used;
        fine = true;
    }
end:
    free(server.p), free(model.p), free(body.p);
    if (key.n) memset(key.p, 0, key.n);
    free(key.p);
    return fine;
}

static void put_message(buf *b, const char *who, view words, AT) {
    if (b->n) put(b, ",", 1);
    put_line(b, "{\"role\":\""), put_line(b, who), put_line(b, "\",\"content\":"), put_json(b, words, at), put(b, "}", 1);
}

/* One question, apart from the talk. */
static buf ask_once(view prompt, view more, AT) {
    buf messages = {0}, reply = {0}, words = {0};
    if (ai.role.n) put_message(&messages, "system", seen_as(&ai.role), at);
    put_message(&messages, "user", prompt, at);
    if (more.n) put_message(&messages, "user", more, at);
    if (ai_request(seen_as(&messages), LIT(""), &reply, at)) {
        words = json_words(seen_as(&reply), LIT("choices.0.message.content"));
        if (!words.n) ai_fail("the AI gave an empty answer");
    }
    free(messages.p), free(reply.p);
    return words;
}

qore_heap *qore_ai_ask(STR(prompt), AT) {
    buf words = ask_once(VIEW(prompt), LIT(""), at);
    return text_from(&words, at);
}

qore_heap *qore_ai_error(AT) { return new_text(seen_as(&ai.problem), at); }

int64_t qore_ai_tokens(AT) {
    (void)at;
    return ai.tokens;
}

void qore_ai_role(STR(instructions), AT) {
    (void)at;
    ai.role.n = 0;
    put_view(&ai.role, VIEW(instructions));
}

/* ----- fields: `city: str, days?: int` ----- */

typedef struct {
    view name;
    char type; /* of `str`, `int`, `float` and `bool`, the first letter */
    bool optional;
} field;

static bool is_name(view v) {
    for (size_t i = 0; i < v.n; i++) {
        char c = v.p[i];
        if (!((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_')) return false;
    }
    return v.n && v.n <= 64;
}

/* Take the next one off `list`. */
static bool next_field(view *list, field *f, AT) {
    *list = trimmed(*list);
    if (!list->n) return false;
    const char *comma = memchr(list->p, ',', list->n);
    view one = {list->p, comma ? (size_t)(comma - list->p) : list->n};
    *list = comma ? (view){comma + 1, list->n - one.n - 1} : (view){"", 0};
    const char *colon = one.n ? memchr(one.p, ':', one.n) : NULL;
    view name = trimmed((view){one.p, colon ? (size_t)(colon - one.p) : 0});
    view type = colon ? trimmed((view){colon + 1, one.n - (size_t)(colon - one.p) - 1}) : (view){"", 0};
    f->optional = name.n && name.p[name.n - 1] == '?';
    if (f->optional) name.n--;
    f->name = name;
    bool known = same(type, LIT("str")) || same(type, LIT("int")) || same(type, LIT("float")) || same(type, LIT("bool"));
    if (!is_name(name) || !known) fail_about("fields look like `city: str, days: int`, not", one, NULL, at);
    f->type = type.p[0];
    return true;
}

static const char *type_word(char type) {
    return type == 's' ? "string" : type == 'i' ? "integer" : type == 'f' ? "number" : "boolean";
}

/* Whether JSON has the fields. Says in `why` what is wrong. */
static bool has_fields(view json, view fields, buf *why, AT) {
    view all = json_at(json, LIT(""), NULL);
    if (!all.p || all.p[0] != '{') {
        put_line(why, "this is not a JSON object");
        return false;
    }
    field f;
    while (next_field(&fields, &f, at)) {
        view v = json_at(json, f.name, NULL);
        if (f.optional && (!v.p || same(v, LIT("null")))) continue;
        int64_t n;
        double x;
        bool good = v.p && (f.type == 's'   ? v.p[0] == '"'
                            : f.type == 'i' ? parse_int(v, &n)
                            : f.type == 'f' ? parse_float(v, &x)
                                            : v.p[0] == 't' || v.p[0] == 'f');
        if (good) continue;
        put_line(why, "the field `"), put_view(why, f.name), put_line(why, v.p ? "` must be of type " : "` is missing; it has the type ");
        put_line(why, type_word(f.type));
        return false;
    }
    return true;
}

/* The JSON object in an answer that may have words or a code block around. */
static view object_in(view v) {
    const char *first = v.n ? memchr(v.p, '{', v.n) : NULL;
    if (!first) return (view){"", 0};
    size_t n = v.n - (size_t)(first - v.p);
    while (n && first[n - 1] != '}') n--;
    return (view){first, n};
}

qore_heap *qore_ai_fill(STR(prompt), STR(fields), AT) {
    view wanted = VIEW(fields);
    buf shape = {0}, why = {0};
    put_line(&shape, "Answer only with one JSON object and nothing around it. Its fields:");
    view list = wanted;
    field f;
    while (next_field(&list, &f, at)) {
        put_line(&shape, "\n- "), put_json(&shape, f.name, at), put_line(&shape, ": "), put_line(&shape, type_word(f.type));
        if (f.optional) put_line(&shape, ", or null if unknown");
    }
    size_t plain = shape.n;
    for (int tries = 0; tries < 3; tries++) {
        buf words = ask_once(VIEW(prompt), seen_as(&shape), at);
        if (!words.n) {
            free(words.p);
            break;
        }
        view json = object_in(seen_as(&words));
        why.n = 0;
        if (has_fields(json, wanted, &why, at)) {
            qore_heap *out = new_text(json, at);
            free(words.p), free(shape.p), free(why.p);
            return out;
        }
        free(words.p);
        ai_fail("the AI did not fill the fields: ");
        put_view(&ai.problem, seen_as(&why));
        shape.n = plain;
        put_line(&shape, "\nAn earlier answer was wrong: "), put_view(&shape, seen_as(&why)), put_line(&shape, ".");
    }
    free(shape.p), free(why.p);
    return new_text(LIT(""), at);
}

/* ----- a talk, and tools ----- */

typedef struct {
    char *name, *fields;
} ai_tool;

QORE_LOCAL ai_tool *ai_tools;
QORE_LOCAL size_t ai_tool_count;

static const ai_tool *find_tool(view name) {
    for (size_t i = 0; i < ai_tool_count; i++) {
        if (same(name, (view){ai_tools[i].name, strlen(ai_tools[i].name)})) return &ai_tools[i];
    }
    return NULL;
}

void qore_ai_tool(STR(name), STR(about), STR(fields), AT) {
    view n = VIEW(name), list = VIEW(fields);
    if (!is_name(n)) fail_about("a tool has a name of letters, digits and `_`, not", n, NULL, at);
    if (find_tool(n)) fail_about("there already is a tool", n, NULL, at);
    buf *b = &ai.tools, needed = {0};
    if (b->n) put(b, ",", 1);
    put_line(b, "{\"type\":\"function\",\"function\":{\"name\":"), put_json(b, n, at);
    put_line(b, ",\"description\":"), put_json(b, VIEW(about), at);
    put_line(b, ",\"parameters\":{\"type\":\"object\",\"properties\":{");
    field f;
    for (bool first = true; next_field(&list, &f, at); first = false) {
        if (!first) put(b, ",", 1);
        put_json(b, f.name, at), put_line(b, ":{\"type\":\""), put_line(b, type_word(f.type)), put_line(b, "\"}");
        if (f.optional) continue;
        if (needed.n) put(&needed, ",", 1);
        put_json(&needed, f.name, at);
    }
    put_line(b, "},\"required\":["), put_view(b, seen_as(&needed)), put_line(b, "]}}}");
    free(needed.p);
    ai_tools = must(realloc(ai_tools, (ai_tool_count + 1) * sizeof *ai_tools));
    ai_tools[ai_tool_count++] = (ai_tool){c_string(n), c_string(VIEW(fields))};
}

/* Tell the model what came out of the call it waits for. */
static void give_result(view result, AT) {
    buf *b = &ai.messages;
    if (b->n) put(b, ",", 1);
    put_line(b, "{\"role\":\"tool\",\"tool_call_id\":"), put_json(b, seen_as(&ai.id), at);
    put_line(b, ",\"content\":"), put_json(b, result, at), put(b, "}", 1);
    ai.open = false;
    ai.call++;
}

/* Look at the calls of the last message until one is fit for the program. */
static bool open_call(AT) {
    while (ai.call < ai.calls) {
        char path[80];
        view reply = seen_as(&ai.reply);
#define PART(into, last)                                                                                          \
    do {                                                                                                          \
        int n = snprintf(path, sizeof path, "choices.0.message.tool_calls.%lld." last, (long long)ai.call);        \
        free(into.p);                                                                                             \
        into = json_words(reply, (view){path, (size_t)n});                                                        \
    } while (0)
        PART(ai.id, "id");
        PART(ai.name, "function.name");
        PART(ai.input, "function.arguments");
        if (!ai.input.n) {
            /* Some servers send the object itself, or nothing if no field is needed. */
            view plain = json_at(reply, (view){path, strlen(path)}, NULL);
            put_view(&ai.input, plain.p && plain.p[0] == '{' ? plain : LIT("{}"));
        }
#undef PART
        const ai_tool *tool = find_tool(seen_as(&ai.name));
        buf why = {0};
        /* Only what the program declared ever reaches it. */
        if (!tool) put_line(&why, "there is no such tool");
        else if (has_fields(seen_as(&ai.input), (view){tool->fields, strlen(tool->fields)}, &why, at)) ai.open = true;
        if (!ai.open) {
            buf result = {0};
            put_line(&result, "Error: "), put_view(&result, seen_as(&why));
            give_result(seen_as(&result), at);
            free(result.p);
        }
        free(why.p);
        if (ai.open) return true;
    }
    return false;
}

/* Every call needs a result before anything else can be said. */
static void close_calls(const char *result, AT) {
    while (ai.call < ai.calls) {
        if (!ai.open) {
            char path[80];
            int n = snprintf(path, sizeof path, "choices.0.message.tool_calls.%lld.id", (long long)ai.call);
            free(ai.id.p);
            ai.id = json_words(seen_as(&ai.reply), (view){path, (size_t)n});
        }
        give_result((view){result, strlen(result)}, at);
    }
}

void qore_ai_say(STR(message), AT) {
    close_calls("Error: the program did not use this tool", at);
    put_message(&ai.messages, "user", VIEW(message), at);
    ai.waiting = true;
    ai.steps = 0;
    ai.answer.n = 0;
}

int64_t qore_ai_next(AT) {
    if (ai.open) give_result(LIT("Error: the program has nothing for this tool"), at);
    ai.answer.n = ai.problem.n = 0;
    for (;;) {
        if (open_call(at)) return 1;
        if (!ai.waiting) return 0;
        if (ai.steps >= (ai.most ? ai.most : 20)) {
            ai_fail("the AI did not finish within the steps it may take");
            return 0;
        }
        buf messages = {0};
        if (ai.role.n) put_message(&messages, "system", seen_as(&ai.role), at);
        if (messages.n && ai.messages.n) put(&messages, ",", 1);
        put_view(&messages, seen_as(&ai.messages));
        bool fine = ai_request(seen_as(&messages), seen_as(&ai.tools), &ai.reply, at);
        free(messages.p);
        if (!fine) return 0;
        ai.steps++;
        view reply = seen_as(&ai.reply);
        int64_t calls = -1;
        view wanted = json_at(reply, LIT("choices.0.message.tool_calls"), &calls);
        bool tools = wanted.p && wanted.p[0] == '[' && calls > 0;
        buf words = json_words(reply, LIT("choices.0.message.content")), *b = &ai.messages;
        if (!tools && !words.n) {
            free(words.p);
            ai_fail("the AI gave an empty answer");
            return 0;
        }
        if (b->n) put(b, ",", 1);
        put_line(b, "{\"role\":\"assistant\",\"content\":"), put_json(b, seen_as(&words), at);
        /* As it came, because some servers keep notes of their own in it. */
        if (tools) put_line(b, ",\"tool_calls\":"), put_view(b, wanted);
        put(b, "}", 1);
        ai.call = 0, ai.calls = tools ? calls : 0;
        ai.waiting = tools;
        if (!tools) put_view(&ai.answer, seen_as(&words));
        free(words.p);
    }
}

int64_t qore_ai_wants(STR(tool), AT) {
    if (!find_tool(VIEW(tool))) fail_about("there is no tool", VIEW(tool), "declare it with `ai::tool`", at);
    return ai.open && same(seen_as(&ai.name), VIEW(tool));
}

qore_heap *qore_ai_input(AT) { return new_text(ai.open ? seen_as(&ai.input) : LIT("{}"), at); }

void qore_ai_give(STR(result), AT) {
    if (!ai.open) fail_with("`ai::give` answers a tool that the AI wants, once", at);
    give_result(VIEW(result), at);
}

qore_heap *qore_ai_answer(AT) { return new_text(seen_as(&ai.answer), at); }

void qore_ai_steps(int64_t most, AT) {
    if (most < 1) fail_with("an AI needs at least one step", at);
    ai.most = most;
}

qore_heap *qore_ai_talk(AT) {
    close_calls("Error: the program did not use this tool", at);
    buf out = {0};
    put(&out, "[", 1), put_view(&out, seen_as(&ai.messages)), put(&out, "]", 1);
    return text_from(&out, at);
}

int64_t qore_ai_resume(STR(talk), AT) {
    (void)at;
    ai.messages.n = ai.answer.n = ai.problem.n = 0;
    ai.call = ai.calls = ai.steps = 0;
    ai.open = ai.waiting = false;
    view v = trimmed(VIEW(talk));
    int64_t count = 0;
    view list = v.n ? json_at(v, LIT(""), &count) : v;
    if (!v.n) return 1;
    if (!list.p || list.p[0] != '[') return 0;
    for (int64_t i = 0; i < count; i++) {
        char path[40];
        int n = snprintf(path, sizeof path, "%lld.role", (long long)i);
        view role = json_at(v, (view){path, (size_t)n}, NULL);
        if (!same(role, LIT("\"user\"")) && !same(role, LIT("\"assistant\"")) && !same(role, LIT("\"tool\""))) return 0;
        /* A person or a result of a tool had the last word. */
        ai.waiting = !same(role, LIT("\"assistant\""));
    }
    put(&ai.messages, list.p + 1, list.n - 2);
    return 1;
}

void qore_ai_forget(AT) { qore_ai_resume(&(qore_str){0}, 0, at); }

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

/* What a task leaves behind. */
#ifdef QORE_THREADS
static void ai_clean(void) {
    buf *all[] = {&ai.role, &ai.tools, &ai.messages, &ai.answer, &ai.problem, &ai.reply, &ai.name, &ai.id, &ai.input};
    for (size_t i = 0; i < sizeof all / sizeof *all; i++) free(all[i]->p);
    for (size_t i = 0; i < ai_tool_count; i++) free(ai_tools[i].name), free(ai_tools[i].fields);
    free(ai_tools);
    memset(&ai, 0, sizeof ai);
    ai_tools = NULL, ai_tool_count = 0;
}
#endif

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
