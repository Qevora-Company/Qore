/* Tasks: calls that run in threads of their own. Compiled only into programs
 * that `spawn`. A task owns its arguments, and its result moves to whoever
 * waits for it, so threads never share memory that changes. */
#include <stdbool.h>
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <windows.h>
typedef SRWLOCK task_lock;
typedef CONDITION_VARIABLE task_signal;
static task_lock tasks_mutex = SRWLOCK_INIT;
static task_signal task_ended = CONDITION_VARIABLE_INIT;
#define tasks_lock() AcquireSRWLockExclusive(&tasks_mutex)
#define tasks_unlock() ReleaseSRWLockExclusive(&tasks_mutex)
#define tasks_wait() SleepConditionVariableSRW(&task_ended, &tasks_mutex, INFINITE, 0)
#define tasks_wake() WakeAllConditionVariable(&task_ended)
#define pause_forever() Sleep(INFINITE)
#else
#include <pthread.h>
#include <unistd.h>
static pthread_mutex_t tasks_mutex = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t task_ended = PTHREAD_COND_INITIALIZER;
#define tasks_lock() pthread_mutex_lock(&tasks_mutex)
#define tasks_unlock() pthread_mutex_unlock(&tasks_mutex)
#define tasks_wait() pthread_cond_wait(&task_ended, &tasks_mutex)
#define tasks_wake() pthread_cond_broadcast(&task_ended)
#define pause_forever() pause()
#endif

#define TASK_STACK ((size_t)8 * 1024 * 1024) /* as much as the first thread */

typedef struct {
    int64_t *block; /* the arguments, then the results */
    int64_t arguments;
    void (*entry)(int64_t *);
    uint32_t slot, generation;
    bool done, claimed;
} task;

static task **tasks;
static uint32_t task_count, *task_generations, *free_tasks, free_task_count;

static void fail_alone(void) {
    static bool failing;
    tasks_lock();
    bool second = failing;
    failing = true;
    tasks_unlock();
    while (second) pause_forever(); /* the first panic ends the program */
}

static QORE_COLD void task_memory(void) {
    fputs("qore panic: out of memory\n", stderr);
    exit(101);
}

/* `block` is a `task` with room for the words behind it. */
int64_t *qore_task_new(int64_t arguments, int64_t results) {
    task *t = (task *)calloc(1, sizeof *t + (size_t)(arguments + results) * 8);
    if (!t) task_memory();
    t->block = (int64_t *)(t + 1);
    t->arguments = arguments;
    return t->block;
}

/* Memory that this thread kept for its next lists. */
static void thread_clean(void) {
    line_flush();
    free(line.p);
    line.p = NULL;
    line.cap = 0;
    for (size_t i = 0; i <= QORE_SMALL / 8; i++) {
        while (pieces[i].first) {
            void *p = pieces[i].first;
            memcpy(&pieces[i].first, p, sizeof(void *));
            free(p);
        }
        pieces[i].count = 0;
    }
#if defined(__linux__) && defined(__LP64__)
    if (spare_size) munmap(spare, spare_size);
    spare = NULL;
    spare_size = 0;
#endif
#ifdef QORE_LIBRARY
    free(seen.document.p);
    free(seen.nodes.p);
    seen.document = seen.nodes = (buf){0};
    seen.filled = false;
    free(http_problem.p);
    http_problem = (buf){0};
    ai_clean();
#endif
}

static void task_run(task *t) {
    t->entry(t->block);
    line_flush();
    tasks_lock();
    t->done = true;
    tasks_wake();
    tasks_unlock();
}

#ifdef _WIN32
static DWORD WINAPI task_main(void *p) {
#else
static void *task_main(void *p) {
#endif
#ifdef QORE_LIBRARY
    in_task = true;
#endif
    task_run((task *)p);
    thread_clean();
    return 0;
}

int64_t qore_task_start(void (*entry)(int64_t *), int64_t *block, const qore_str *at) {
    (void)at;
    task *t = (task *)(void *)block - 1;
    t->entry = entry;
    tasks_lock();
    if (!free_task_count) {
        uint32_t more = task_count ? task_count * 2 : 64;
        tasks = (task **)realloc(tasks, more * sizeof *tasks);
        task_generations = (uint32_t *)realloc(task_generations, more * sizeof *task_generations);
        free_tasks = (uint32_t *)realloc(free_tasks, more * sizeof *free_tasks);
        if (!tasks || !task_generations || !free_tasks) task_memory();
        for (uint32_t i = more; i-- > task_count;) {
            tasks[i] = NULL;
            task_generations[i] = 1;
            free_tasks[free_task_count++] = i;
        }
        task_count = more;
    }
    t->slot = free_tasks[--free_task_count];
    t->generation = task_generations[t->slot];
    tasks[t->slot] = t;
    int64_t id = (int64_t)((uint64_t)t->generation << 32 | t->slot);
    tasks_unlock();
#ifdef _WIN32
    HANDLE thread = CreateThread(NULL, TASK_STACK, task_main, t, STACK_SIZE_PARAM_IS_A_RESERVATION, NULL);
    bool started = thread != NULL;
    if (started) CloseHandle(thread);
#else
    pthread_t thread;
    pthread_attr_t wanted;
    pthread_attr_init(&wanted);
    pthread_attr_setdetachstate(&wanted, PTHREAD_CREATE_DETACHED);
    pthread_attr_setstacksize(&wanted, TASK_STACK);
    bool started = pthread_create(&thread, &wanted, task_main, t) == 0;
    pthread_attr_destroy(&wanted);
#endif
    if (!started) {
        /* The system allows no more threads: do the work now. */
#ifdef QORE_LIBRARY
        bool before = in_task;
        in_task = true;
        task_run(t);
        in_task = before;
#else
        task_run(t);
#endif
    }
    return id;
}

/* The task behind `id`, or null once it was waited for. Needs the lock. */
static task *task_find(int64_t id) {
    uint32_t slot = (uint32_t)id;
    task *t = slot < task_count ? tasks[slot] : NULL;
    return t && t->generation == (uint32_t)((uint64_t)id >> 32) ? t : NULL;
}

int64_t *qore_task_wait(int64_t id, const qore_str *at) {
    tasks_lock();
    task *t = task_find(id);
    if (!t || t->claimed) {
        tasks_unlock();
        static const char message[] = "this task was already waited for";
        fail(message, sizeof message - 1, at);
        return NULL;
    }
    t->claimed = true;
    while (!t->done) tasks_wait();
    tasks_unlock();
    return t->block + t->arguments;
}

void qore_task_free(int64_t id) {
    tasks_lock();
    task *t = task_find(id);
    tasks[t->slot] = NULL;
    if (!++task_generations[t->slot]) task_generations[t->slot] = 1;
    free_tasks[free_task_count++] = t->slot;
    tasks_unlock();
    free(t);
}

int64_t qore_task_done(int64_t id) {
    tasks_lock();
    task *t = task_find(id);
    bool done = !t || t->done;
    tasks_unlock();
    return done;
}
