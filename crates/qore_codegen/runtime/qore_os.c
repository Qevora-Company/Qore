/* Library functions that talk to the system: folders, other programs, HTTP
 * through `curl`, arguments and the keyboard. */
#ifndef _WIN32
#include <dirent.h>
#include <poll.h>
#include <signal.h>
#include <sys/wait.h>
#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif
#endif
#ifdef QORE_THREADS
#ifdef _WIN32
static SRWLOCK os_mutex = SRWLOCK_INIT;
#define os_lock() AcquireSRWLockExclusive(&os_mutex)
#define os_unlock() ReleaseSRWLockExclusive(&os_mutex)
#else
#include <pthread.h>
static pthread_mutex_t os_mutex = PTHREAD_MUTEX_INITIALIZER;
#define os_lock() pthread_mutex_lock(&os_mutex)
#define os_unlock() pthread_mutex_unlock(&os_mutex)
#endif
#else
#define os_lock() (void)0
#define os_unlock() (void)0
#endif

#ifdef _WIN32
#define PATH_IS_WINDOWS 1
#else
#define PATH_IS_WINDOWS 0
#endif

static qore_heap *text_from(buf *b, AT) {
    qore_heap *h = new_text((view){b->p, b->n}, at);
    free(b->p);
    *b = (buf){0};
    return h;
}

/* ----- files and folders ----- */

static bool about_file(view path, file_info *info, AT) {
    if (!path.n) return false; /* No file has an empty name. */
    char *p = path_string(path, at);
    bool found = find_file(p, info);
    free(p);
    return found;
}

int64_t qore_file_size(STR(path), AT) {
    file_info info;
    return about_file(VIEW(path), &info, at) ? (int64_t)info.st_size : -1;
}

int64_t qore_file_changed(STR(path), AT) {
    file_info info;
    if (!about_file(VIEW(path), &info, at)) return -1;
#ifdef __linux__
    return (int64_t)info.st_mtim.tv_sec * 1000 + info.st_mtim.tv_nsec / 1000000;
#else
    return (int64_t)info.st_mtime * 1000;
#endif
}

int64_t qore_file_is_folder(STR(path), AT) {
    file_info info;
    return about_file(VIEW(path), &info, at) && (info.st_mode & S_IFMT) == S_IFDIR;
}

static int by_name(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}

qore_heap *qore_file_list(STR(path), AT) {
    char *folder = path_string(VIEW(path), at), **names = NULL;
    size_t count = 0, capacity = 0;
#define ADD_NAME(entry)                                             \
    do {                                                            \
        if (count == capacity) {                                    \
            capacity = capacity ? capacity * 2 : 32;                \
            names = must(realloc(names, capacity * sizeof *names)); \
        }                                                           \
        names[count++] = entry;                                     \
    } while (0)
#ifdef _WIN32
    buf pattern = {0};
    put_view(&pattern, (view){folder, strlen(folder)});
    put(&pattern, "/*", 3);
    wchar_t *w = wide(pattern.p);
    free(pattern.p);
    WIN32_FIND_DATAW found;
    HANDLE search = FindFirstFileW(w, &found);
    free(w);
    if (search != INVALID_HANDLE_VALUE) {
        do {
            if (!wcscmp(found.cFileName, L".") || !wcscmp(found.cFileName, L"..")) continue;
            buf name = {0};
            put_wide(&name, found.cFileName);
            put(&name, found.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY ? "/" : "", found.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY ? 2 : 1);
            ADD_NAME(name.p);
        } while (FindNextFileW(search, &found));
        FindClose(search);
    }
#else
    DIR *search = opendir(folder);
    for (struct dirent *found; search && (found = readdir(search));) {
        if (!strcmp(found->d_name, ".") || !strcmp(found->d_name, "..")) continue;
        buf name = {0};
        put(&name, folder, strlen(folder));
        put(&name, "/", 1);
        size_t start = name.n;
        put(&name, found->d_name, strlen(found->d_name) + 1);
        file_info info;
        bool is_folder = find_file(name.p, &info) && (info.st_mode & S_IFMT) == S_IFDIR;
        name.n--;
        put(&name, is_folder ? "/" : "", is_folder ? 2 : 1);
        ADD_NAME(must(strdup(name.p + start)));
        free(name.p);
    }
    if (search) closedir(search);
#endif
#undef ADD_NAME
    free(folder);
    if (count) qsort(names, count, sizeof *names, by_name);
    buf out = {0};
    for (size_t i = 0; i < count; i++) {
        /* A line break in a name would look like two names. */
        if (!strchr(names[i], '\n')) {
            if (out.n) put(&out, "\n", 1);
            put(&out, names[i], strlen(names[i]));
        }
        free(names[i]);
    }
    free(names);
    return text_from(&out, at);
}

static bool make_folder(const char *path) {
#ifdef _WIN32
    wchar_t *w = wide(path);
    bool fine = CreateDirectoryW(w, NULL) != 0;
    free(w);
#else
    bool fine = mkdir(path, 0777) == 0;
#endif
    file_info info;
    return fine || (find_file(path, &info) && (info.st_mode & S_IFMT) == S_IFDIR);
}

int64_t qore_file_make_folder(STR(path), AT) {
    char *p = path_string(VIEW(path), at);
    for (char *c = p + 1; *p && *c; c++) {
        if (*c != '/' && *c != '\\') continue;
#ifndef _WIN32
        if (*c == '\\') continue;
#endif
        char old = *c;
        *c = 0;
        make_folder(p);
        *c = old;
    }
    bool fine = make_folder(p);
    free(p);
    return fine;
}

int64_t qore_file_move(STR(from), STR(to), AT) {
    char *a = path_string(VIEW(from), at), *b = path_string(VIEW(to), at);
    bool fine = move_file(a, b);
    free(a);
    free(b);
    return fine;
}

int64_t qore_file_remove(STR(path), AT) {
    char *p = path_string(VIEW(path), at);
#ifdef _WIN32
    wchar_t *w = wide(p);
    bool fine = DeleteFileW(w) || RemoveDirectoryW(w);
    free(w);
#else
    bool fine = remove(p) == 0;
#endif
    free(p);
    return fine;
}

/* ----- other programs ----- */

typedef struct {
    bool ended;
    int64_t status;
    buf output; /* what was read and not yet asked for */
#ifdef _WIN32
    HANDLE process, job, from, to;
#else
    pid_t pid;
    int from, to; /* -1 once closed */
#endif
} program;

static program **programs;
static size_t program_count;

/* Each line of `list` as a string, with `first` before them and NULL after. */
static char **argument_list(view first, view list) {
    size_t count = 0;
    char **out = must(malloc((list.n + 3) * sizeof *out));
    out[count++] = c_string(first);
    while (list.n) {
        const char *end = memchr(list.p, '\n', list.n);
        view line = {list.p, end ? (size_t)(end - list.p) : list.n};
        list = end ? (view){end + 1, list.n - line.n - 1} : (view){"", 0};
        out[count++] = c_string(line);
    }
    out[count] = NULL;
    return out;
}

static void free_list(char **list) {
    for (char **s = list; *s; s++) free(*s);
    free(list);
}

#ifdef _WIN32
/* The way that programs on Windows take their command line apart. */
static void put_quoted(buf *b, const char *s) {
    if (*s && !strpbrk(s, " \t\n\v\"")) {
        put(b, s, strlen(s));
        return;
    }
    put(b, "\"", 1);
    for (;; s++) {
        size_t slashes = 0;
        while (*s == '\\') s++, slashes++;
        if (!*s || *s == '"') slashes = slashes * 2 + (*s == '"');
        while (slashes--) put(b, "\\", 1);
        if (!*s) break;
        put(b, s, 1);
    }
    put(b, "\"", 1);
}

static bool program_open(program *p, const char *folder, char **args) {
    SECURITY_ATTRIBUTES share = {.nLength = sizeof share, .bInheritHandle = TRUE};
    HANDLE in = NULL, out = NULL;
    if (!CreatePipe(&p->from, &out, &share, 1 << 16)) return false;
    if (!CreatePipe(&in, &p->to, &share, 1 << 16)) {
        CloseHandle(p->from), CloseHandle(out);
        return false;
    }
    SetHandleInformation(p->from, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(p->to, HANDLE_FLAG_INHERIT, 0);
    DWORD mode = PIPE_NOWAIT;
    SetNamedPipeHandleState(p->to, &mode, NULL, NULL);
    /* The program gets these two handles and no other. */
    HANDLE given[2] = {in, out};
    SIZE_T size = 0;
    InitializeProcThreadAttributeList(NULL, 1, 0, &size);
    LPPROC_THREAD_ATTRIBUTE_LIST list = must(malloc(size));
    InitializeProcThreadAttributeList(list, 1, 0, &size);
    UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, given, sizeof given, NULL, NULL);
    STARTUPINFOEXW start = {.lpAttributeList = list};
    start.StartupInfo.cb = sizeof start;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    start.StartupInfo.hStdInput = in;
    start.StartupInfo.hStdOutput = start.StartupInfo.hStdError = out;
    buf line = {0};
    /* A path is relative to the folder, as on other systems. */
    bool relative = strpbrk(args[0], "/\\") && args[0][0] != '/' && args[0][0] != '\\' && (!args[0][0] || args[0][1] != ':');
    if (relative) {
        buf path = {0};
        put(&path, folder, strlen(folder));
        put(&path, "/", 1);
        put(&path, args[0], strlen(args[0]) + 1);
        put_quoted(&line, path.p);
        free(path.p);
    } else {
        put_quoted(&line, args[0]);
    }
    for (char **a = args + 1; *a; a++) put(&line, " ", 1), put_quoted(&line, *a);
    put(&line, "", 1);
    wchar_t *command = wide(line.p), *place = wide(folder);
    free(line.p);
    PROCESS_INFORMATION made;
    DWORD flags = CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT;
    bool fine = CreateProcessW(NULL, command, NULL, NULL, TRUE, flags, NULL, *place ? place : NULL, &start.StartupInfo, &made);
    free(command);
    free(place);
    DeleteProcThreadAttributeList(list);
    free(list);
    CloseHandle(in);
    CloseHandle(out);
    if (!fine) {
        CloseHandle(p->from), CloseHandle(p->to);
        return false;
    }
    /* Whatever it starts ends with it, and all of it with this program. */
    p->job = CreateJobObjectW(NULL, NULL);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits = {0};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    SetInformationJobObject(p->job, JobObjectExtendedLimitInformation, &limits, sizeof limits);
    AssignProcessToJobObject(p->job, made.hProcess);
    ResumeThread(made.hThread);
    CloseHandle(made.hThread);
    p->process = made.hProcess;
    return true;
}

static void program_read(program *p) {
    DWORD ready, got;
    while (p->from && PeekNamedPipe(p->from, NULL, 0, NULL, &ready, NULL) && ready) {
        if (!ReadFile(p->from, room(&p->output, ready), ready, &got, NULL) || !got) break;
        p->output.n += got;
    }
}

static void program_close_input(program *p) {
    if (p->to) CloseHandle(p->to);
    p->to = NULL;
}

/* Bytes taken, or -1 if nobody listens. */
static int64_t program_write(program *p, view v) {
    size_t done = 0;
    while (p->to && done < v.n) {
        DWORD part = v.n - done > 4096 ? 4096 : (DWORD)(v.n - done), took = 0;
        if (!WriteFile(p->to, v.p + done, part, &took, NULL)) {
            program_close_input(p);
            return -1;
        }
        if (!took) break;
        done += took;
    }
    return p->to ? (int64_t)done : -1;
}

static void program_look(program *p, int wait) {
    program_read(p);
    if (p->ended) return;
    if (WaitForSingleObject(p->process, wait ? 5 : 0) != WAIT_OBJECT_0) return;
    DWORD code = 0;
    GetExitCodeProcess(p->process, &code);
    program_read(p);
    p->ended = true;
    p->status = (int32_t)code;
    program_close_input(p);
    CloseHandle(p->from), CloseHandle(p->process), CloseHandle(p->job);
    p->from = NULL;
}

static void program_stop(program *p) {
    if (!p->ended) TerminateJobObject(p->job, (UINT)-1);
}

static void rest(int ms) { Sleep((DWORD)ms); }
#else
extern char **environ;

static bool program_open(program *p, const char *folder, char **args) {
    int in[2], out[2], report[2];
    if (pipe(in)) return false;
    if (pipe(out)) {
        close(in[0]), close(in[1]);
        return false;
    }
    if (pipe(report)) {
        close(in[0]), close(in[1]), close(out[0]), close(out[1]);
        return false;
    }
    fcntl(report[1], F_SETFD, FD_CLOEXEC);
    fflush(stdout);
    long limit = sysconf(_SC_OPEN_MAX);
    if (limit < 0 || limit > 65536) limit = 65536;
    pid_t parent = getpid(), pid = fork();
    if (pid == 0) {
        /* Only calls that are safe between fork and exec. */
        setpgid(0, 0);
#ifdef __linux__
        prctl(PR_SET_PDEATHSIG, SIGKILL);
        if (getppid() != parent) _exit(127);
#endif
        (void)parent;
        dup2(in[0], 0), dup2(out[1], 1), dup2(out[1], 2);
        for (int fd = 3; fd < limit; fd++) {
            if (fd != report[1]) close(fd);
        }
        signal(SIGPIPE, SIG_DFL), signal(SIGINT, SIG_DFL), signal(SIGTERM, SIG_DFL);
        sigset_t none;
        sigemptyset(&none);
        sigprocmask(SIG_SETMASK, &none, NULL);
        if (!*folder || chdir(folder) == 0) execvp(args[0], args);
        char bad = 1;
        if (write(report[1], &bad, 1) < 0) _exit(126);
        _exit(127);
    }
    close(in[0]), close(out[1]), close(report[1]);
    char bad;
    ssize_t failed = pid < 0 ? 1 : 0;
    while (pid > 0 && (failed = read(report[0], &bad, 1)) < 0 && errno == EINTR) continue;
    close(report[0]);
    if (failed) {
        if (pid > 0) waitpid(pid, NULL, 0);
        close(in[1]), close(out[0]);
        return false;
    }
    setpgid(pid, pid);
    fcntl(in[1], F_SETFL, O_NONBLOCK), fcntl(out[0], F_SETFL, O_NONBLOCK);
    fcntl(in[1], F_SETFD, FD_CLOEXEC), fcntl(out[0], F_SETFD, FD_CLOEXEC);
    p->pid = pid, p->to = in[1], p->from = out[0];
    return true;
}

static void program_read(program *p) {
    while (p->from >= 0) {
        ssize_t got = read(p->from, room(&p->output, 65536), 65536);
        if (got > 0) {
            p->output.n += (size_t)got;
        } else if (got == 0 || (errno != EAGAIN && errno != EINTR)) {
            close(p->from);
            p->from = -1;
        } else if (errno == EAGAIN) {
            break;
        }
    }
}

static void program_close_input(program *p) {
    if (p->to >= 0) close(p->to);
    p->to = -1;
}

/* Bytes taken, or -1 if nobody listens. */
static int64_t program_write(program *p, view v) {
    if (p->to < 0) return -1;
    /* Writing to a program that is gone must not end this one. */
    sigset_t pipe_signal, before, waiting;
    sigemptyset(&pipe_signal), sigaddset(&pipe_signal, SIGPIPE);
    sigpending(&waiting);
    bool was = sigismember(&waiting, SIGPIPE);
    sigprocmask(SIG_BLOCK, &pipe_signal, &before);
    size_t done = 0;
    while (done < v.n) {
        ssize_t took = write(p->to, v.p + done, v.n - done);
        if (took > 0) {
            done += (size_t)took;
        } else if (errno == EPIPE) {
            program_close_input(p);
            sigpending(&waiting);
            int got;
            if (!was && sigismember(&waiting, SIGPIPE)) sigwait(&pipe_signal, &got);
            break;
        } else if (errno != EINTR) {
            break;
        }
    }
    sigprocmask(SIG_SETMASK, &before, NULL);
    return p->to >= 0 ? (int64_t)done : -1;
}

static void program_look(program *p, int wait) {
    if (wait && !p->ended) {
        struct pollfd ready = {.fd = p->from, .events = POLLIN};
        poll(&ready, 1, 5);
    }
    program_read(p);
    if (p->ended) return;
    int status;
    pid_t gone = waitpid(p->pid, &status, WNOHANG);
    if (gone == 0 || (gone < 0 && errno == EINTR)) return;
    program_read(p);
    p->ended = true;
    p->status = gone > 0 && WIFEXITED(status) ? WEXITSTATUS(status) : -1;
    program_close_input(p);
    if (p->from >= 0) close(p->from);
    p->from = -1;
    kill(-p->pid, SIGKILL); /* what it left running */
}

static void program_stop(program *p) {
    if (!p->ended) kill(-p->pid, SIGKILL);
}

static void rest(int ms) {
    struct timespec t = {ms / 1000, ms % 1000 * 1000000L};
    while (nanosleep(&t, &t) != 0 && errno == EINTR) continue;
}
#endif

/* Run to the end. False if it could not start. */
static bool run_program(const char *folder, char **args, view input, buf *output, int64_t *status) {
    program p = {0};
    os_lock(); /* no other program may inherit these pipes */
    bool fine = program_open(&p, folder, args);
    os_unlock();
    if (!fine) return false;
    while (!p.ended) {
        if (input.n) {
            int64_t took = program_write(&p, input);
            input = took < 0 ? (view){"", 0} : (view){input.p + took, input.n - (size_t)took};
        }
        if (!input.n) program_close_input(&p);
        program_look(&p, 1);
    }
    *output = p.output;
    *status = p.status;
    return true;
}

QORE_LOCAL int64_t run_status = -1;

static char *folder_string(view folder, AT) {
    if (folder.n && memchr(folder.p, 0, folder.n)) fail_with("invalid folder path", at);
    return c_string(folder);
}

static char **checked_arguments(view name, view arguments, AT) {
    if (!name.n || memchr(name.p, 0, name.n) || (arguments.n && memchr(arguments.p, 0, arguments.n)))
        fail_with("a program and its arguments need text without zero bytes", at);
    return argument_list(name, arguments);
}

qore_heap *qore_process_run(STR(folder), STR(name), STR(arguments), STR(input), AT) {
    char *place = folder_string(VIEW(folder), at), **args = checked_arguments(VIEW(name), VIEW(arguments), at);
    buf output = {0};
    if (!run_program(place, args, VIEW(input), &output, &run_status)) run_status = -1;
    free(place);
    free_list(args);
    return text_from(&output, at);
}

int64_t qore_process_result(AT) {
    (void)at;
    return run_status;
}

static void stop_programs(void) {
    for (size_t i = 0; i < program_count; i++) program_stop(programs[i]);
}

int64_t qore_process_start(STR(folder), STR(name), STR(arguments), AT) {
    char *place = folder_string(VIEW(folder), at), **args = checked_arguments(VIEW(name), VIEW(arguments), at);
    program *p = must(calloc(1, sizeof *p));
    os_lock();
    int64_t id = 0;
    if (program_open(p, place, args)) {
        if (!programs) atexit(stop_programs);
        programs = must(realloc(programs, (program_count + 1) * sizeof *programs));
        programs[program_count++] = p;
        id = (int64_t)program_count;
    } else {
        free(p);
    }
    os_unlock();
    free(place);
    free_list(args);
    return id;
}

/* With the lock, which the caller gives back. */
static program *find_program(int64_t id, AT) {
    os_lock();
    if (id < 1 || (uint64_t)id > program_count) {
        os_unlock();
        fail_with("there is no program with this number", at);
    }
    return programs[id - 1];
}

qore_heap *qore_process_output(int64_t id, AT) {
    program *p = find_program(id, at);
    program_look(p, 0);
    buf output = p->output;
    p->output = (buf){0};
    os_unlock();
    return text_from(&output, at);
}

int64_t qore_process_write(int64_t id, STR(input), AT) {
    view v = VIEW(input);
    for (;;) {
        program *p = find_program(id, at);
        program_look(p, 0);
        int64_t took = program_write(p, v);
        os_unlock();
        if (took < 0) return 0;
        v.p += took, v.n -= (size_t)took;
        if (!v.n) return 1;
        rest(2);
    }
}

int64_t qore_process_running(int64_t id, AT) {
    program *p = find_program(id, at);
    program_look(p, 0);
    bool ended = p->ended;
    os_unlock();
    return !ended;
}

int64_t qore_process_status(int64_t id, AT) {
    for (int ms = 1;; ms = ms < 20 ? ms * 2 : 20) {
        program *p = find_program(id, at);
        program_look(p, 0);
        bool ended = p->ended;
        int64_t status = p->status;
        os_unlock();
        if (ended) return status;
        rest(ms);
    }
}

void qore_process_stop(int64_t id, AT) {
    program_stop(find_program(id, at));
    os_unlock();
}

int64_t qore_process_open(STR(what), AT) {
    char *name = path_string(VIEW(what), at);
#ifdef _WIN32
    wchar_t *w = wide(name);
    bool fine = (INT_PTR)ShellExecuteW(NULL, L"open", w, NULL, NULL, SW_SHOWNORMAL) > 32;
    free(w);
#else
    /* Not an option, whatever it looks like. */
    bool fine = name[0] != '-';
    if (fine) {
#ifdef __APPLE__
        char *args[] = {"open", name, NULL};
#else
        char *args[] = {"xdg-open", name, NULL};
#endif
        buf output = {0};
        int64_t status = -1;
        fine = run_program("", args, LIT(""), &output, &status) && status == 0;
        free(output.p);
    }
#endif
    free(name);
    return fine;
}

/* ----- HTTP ----- */

QORE_LOCAL int64_t http_status;
QORE_LOCAL buf http_problem;

static void put_text(buf *b, const char *s) { put(b, s, strlen(s)); }

/* A value in a file for `curl --config`. */
static void put_option(buf *b, const char *name, view v) {
    put_text(b, name);
    put_text(b, " = \"");
    for (size_t i = 0; i < v.n; i++) {
        char c = v.p[i];
        if (c == '\n') put(b, "\\n", 2);
        else if (c == '\r') put(b, "\\r", 2);
        else if (c == '"' || c == '\\') put(b, "\\", 1), put(b, &c, 1);
        else put(b, &c, 1);
    }
    put_text(b, "\"\n");
}

static bool word_is(view v, const char *word) {
    for (size_t i = 0; i < v.n; i++) {
        char c = v.p[i];
        if (!word[i] || (c >= 'A' && c <= 'Z' ? c + 32 : c) != word[i]) return false;
    }
    return !word[v.n];
}

/* `curl` keeps up with certificates, proxies and new protocols, and every
 * system updates it. The request goes to its input, because other users of the
 * computer can see the arguments of a program. */
qore_heap *qore_http_send(STR(method), STR(url), STR(headers), STR(body), AT) {
    view way = VIEW(method), address = VIEW(url), lines = VIEW(headers), content = VIEW(body);
    http_status = 0;
    http_problem.n = 0;
    for (size_t i = 0; i < way.n; i++) {
        if (way.p[i] < 'A' || way.p[i] > 'Z') fail_with("an HTTP method is a word such as GET", at);
    }
    if (!way.n) fail_with("an HTTP method is a word such as GET", at);
    if (address.n < 8 || (memcmp(address.p, "http://", 7) && memcmp(address.p, "https://", 8))) {
        put_text(&http_problem, "the address must start with http:// or https://");
        return new_text(LIT(""), at);
    }
    if (memchr(address.p, 0, address.n) || (lines.n && memchr(lines.p, 0, lines.n)) || (content.n && memchr(content.p, 0, content.n))) {
        put_text(&http_problem, "a request cannot have zero bytes");
        return new_text(LIT(""), at);
    }
    buf config = {0};
    put_text(&config,
             "silent\nshow-error\nlocation\ngloboff\nmax-redirs = 10\nproto = \"=http,https\"\nproto-redir = \"=http,https\"\n"
             "connect-timeout = 20\nmax-time = 600\nwrite-out = \"\\n%{http_code}\"\nheader = \"Expect:\"\n");
    put_option(&config, "url", address);
    bool typed = false, named = false;
    while (lines.n) {
        const char *end = memchr(lines.p, '\n', lines.n);
        view line = {lines.p, end ? (size_t)(end - lines.p) : lines.n};
        lines = end ? (view){end + 1, lines.n - line.n - 1} : (view){"", 0};
        while (line.n && (line.p[line.n - 1] == '\r' || line.p[line.n - 1] == ' ')) line.n--;
        const char *colon = line.n ? memchr(line.p, ':', line.n) : NULL;
        if (!colon) continue; /* also keeps `@file` from meaning a file */
        view name = {line.p, (size_t)(colon - line.p)};
        typed |= word_is(name, "content-type");
        named |= word_is(name, "user-agent");
        if (name.n && line.p[0] != '@') put_option(&config, "header", line);
    }
    if (!named) put_text(&config, "user-agent = \"qore\"\n");
    bool post = word_is(way, "post");
    if (word_is(way, "head")) {
        put_text(&config, "head\n");
    } else {
        if (content.n || post) {
            put_option(&config, "data-raw", content);
            bool json = content.n && (content.p[0] == '{' || content.p[0] == '[');
            if (!typed) put_text(&config, json ? "header = \"Content-Type: application/json\"\n" : "header = \"Content-Type: text/plain; charset=utf-8\"\n");
        }
        if (!(post || (word_is(way, "get") && !content.n))) put_option(&config, "request", way);
    }
#ifdef _WIN32
    /* The one of the system, and never one that lies in the current folder. */
    wchar_t system[MAX_PATH + 16];
    UINT length = GetSystemDirectoryW(system, MAX_PATH);
    wcscpy(system + length, L"\\curl.exe");
    buf path = {0};
    put_wide(&path, system);
    put(&path, "", 1);
    char *args[] = {path.p, "-q", "--config", "-", NULL};
#else
    char *args[] = {"curl", "-q", "--config", "-", NULL};
#endif
    buf output = {0};
    int64_t status = 0;
    bool started = run_program("", args, (view){config.p, config.n}, &output, &status);
#ifdef _WIN32
    free(path.p);
#endif
    free(config.p);
    if (!started) {
        put_text(&http_problem, "`curl` is not installed");
        return new_text(LIT(""), at);
    }
    /* The status is on a line of its own at the end. */
    size_t end = output.n;
    while (end && output.p[end - 1] != '\n') end--;
    if (status != 0 || !end) {
        size_t from = output.n;
        while (from && !(output.n - from >= 6 && !memcmp(output.p + from, "curl: ", 6))) from--;
        size_t stop = from;
        while (stop < output.n && output.p[stop] != '\n' && output.p[stop] != '\r') stop++;
        put(&http_problem, output.p + from, stop - from);
        if (!http_problem.n) put_text(&http_problem, "`curl` failed");
        free(output.p);
        return new_text(LIT(""), at);
    }
    for (size_t i = end; i < output.n; i++) http_status = http_status * 10 + (output.p[i] - '0');
    output.n = end - 1;
    return text_from(&output, at);
}

qore_heap *qore_http_get(STR(url), AT) {
    static const qore_str method = {3, "GET"}, none = {0, ""};
    return qore_http_send(&method, 0, url, url_is_text, &none, 0, &none, 0, at);
}

qore_heap *qore_http_post(STR(url), STR(body), AT) {
    static const qore_str method = {4, "POST"}, none = {0, ""};
    return qore_http_send(&method, 0, url, url_is_text, &none, 0, body, body_is_text, at);
}

int64_t qore_http_status(AT) {
    (void)at;
    return http_status;
}

qore_heap *qore_http_error(AT) {
    return new_text((view){http_problem.p, http_problem.n}, at);
}

/* ----- the program itself ----- */

#ifdef _WIN32
/* The arguments as UTF-8, read once. */
static char **wide_arguments(int *count) {
    static char **list;
    static int n;
    os_lock();
    if (!list) {
        /* Backslashes before a quote, and quotes, as `put_quoted` writes them. */
        const wchar_t *c = GetCommandLineW();
        list = must(malloc((wcslen(c) + 2) * sizeof *list));
        while (*c) {
            while (*c == ' ' || *c == '\t') c++;
            if (!*c) break;
            wchar_t *word = must(malloc((wcslen(c) + 1) * sizeof *word));
            size_t size = 0;
            for (bool quoted = false; *c && (quoted || (*c != ' ' && *c != '\t'));) {
                size_t slashes = 0;
                while (*c == '\\') c++, slashes++;
                size_t keep = *c == '"' && n ? slashes / 2 : slashes;
                while (keep--) word[size++] = '\\';
                if (*c == '"') {
                    if (n && slashes % 2) word[size++] = '"';
                    else quoted = !quoted;
                    c++;
                } else if (*c && !slashes) {
                    word[size++] = *c++;
                }
            }
            word[size] = 0;
            buf plain = {0};
            put_wide(&plain, word);
            put(&plain, "", 1);
            free(word);
            list[n++] = plain.p;
        }
    }
    os_unlock();
    *count = n;
    return list;
}
#else
static char **wide_arguments(int *count) {
    *count = arg_count;
    return arg_values;
}
#endif

void qore_env_set(STR(name), STR(value), AT) {
    view n = VIEW(name), v = VIEW(value);
    if (!n.n || memchr(n.p, 0, n.n) || memchr(n.p, '=', n.n) || (v.n && memchr(v.p, 0, v.n))) fail_with("invalid environment variable", at);
    char *a = c_string(n), *b = c_string(v);
#ifdef _WIN32
    wchar_t *x = wide(a), *y = wide(b);
    _wputenv_s(x, y);
    SetEnvironmentVariableW(x, y);
    free(x);
    free(y);
#else
    setenv(a, b, 1);
#endif
    free(a);
    free(b);
}

int64_t qore_env_args(AT) {
    (void)at;
    int count;
    wide_arguments(&count);
    return count > 0 ? count - 1 : 0;
}

qore_heap *qore_env_arg(int64_t index, AT) {
    int count;
    char **list = wide_arguments(&count);
    if (index < 0 || index >= count - 1) return new_text(LIT(""), at);
    return new_text((view){list[index + 1], strlen(list[index + 1])}, at);
}

qore_heap *qore_env_program(AT) {
    buf path = {0};
#ifdef _WIN32
    wchar_t name[4096];
    if (GetModuleFileNameW(NULL, name, 4096)) put_wide(&path, name);
#elif defined(__APPLE__)
    uint32_t size = 4096;
    char name[4096], full[4096];
    if (_NSGetExecutablePath(name, &size) == 0 && realpath(name, full)) put_text(&path, full);
#else
    char name[4096];
    ssize_t n = readlink("/proc/self/exe", name, sizeof name);
    if (n > 0) put(&path, name, (size_t)n);
#endif
    for (size_t i = 0; i < path.n; i++) {
        if (PATH_IS_WINDOWS && path.p[i] == '\\') path.p[i] = '/';
    }
    return text_from(&path, at);
}

qore_heap *qore_env_folder(AT) {
    buf path = {0};
#ifdef _WIN32
    wchar_t name[4096];
    if (GetCurrentDirectoryW(4096, name)) put_wide(&path, name);
#else
    char name[4096];
    if (getcwd(name, sizeof name)) put_text(&path, name);
#endif
    for (size_t i = 0; i < path.n; i++) {
        if (PATH_IS_WINDOWS && path.p[i] == '\\') path.p[i] = '/';
    }
    return text_from(&path, at);
}

qore_heap *qore_env_os(AT) {
#ifdef _WIN32
    return new_text(LIT("windows"), at);
#elif defined(__APPLE__)
    return new_text(LIT("macos"), at);
#else
    return new_text(LIT("linux"), at);
#endif
}

qore_heap *qore_input_line(AT) {
    line_flush();
    fflush(stdout);
    buf line_read = {0};
    int c;
    while ((c = getchar()) != EOF && c != '\n') {
        *room(&line_read, 1) = (char)c;
        line_read.n++;
    }
    if (line_read.n && line_read.p[line_read.n - 1] == '\r') line_read.n--;
    return text_from(&line_read, at);
}

int64_t qore_input_ended(AT) {
    (void)at;
    line_flush();
    fflush(stdout);
    int c = getchar();
    if (c != EOF) ungetc(c, stdin);
    return c == EOF;
}

void qore_time_sleep(int64_t ms, AT) {
    if (ms < 0) fail_with("time::sleep needs a positive time", at);
    line_flush();
    fflush(stdout);
    while (ms > 0) {
        int part = ms > 1000000 ? 1000000 : (int)ms;
        rest(part);
        ms -= part;
    }
}
