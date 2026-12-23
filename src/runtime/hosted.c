/* While a test runs, a failure jumps back to the test runner instead of exiting. */
static jmp_buf esh_test_jump;
static int esh_test_active;
static char esh_test_message[2048];
static void esh_fail(const char *message) {
    if (esh_test_active) {
        snprintf(esh_test_message, sizeof esh_test_message, "%s", message);
        esh_test_active = 0;
        longjmp(esh_test_jump, 1);
    }
    fprintf(stderr, "ESH runtime error: %s\n", message);
    exit(1);
}
static void esh_fail_str(EshStr message) {
    if (esh_test_active) {
        char buffer[2048];
        snprintf(buffer, sizeof buffer, "%.*s", (int)(message.len > 2000 ? 2000 : message.len), (const char *)message.ptr);
        esh_fail(buffer);
    }
    fprintf(stderr, "ESH runtime error: %.*s\n", (int)(message.len > 4096 ? 4096 : message.len), (const char *)message.ptr);
    exit(1);
}
static void esh_print_str(EshStr text, bool newline) {
    if (text.len) fwrite(text.ptr, 1, (size_t)text.len, stdout);
    if (newline) putchar('\n');
}
static void *esh_heap_alloc(size_t size) { return calloc(1, size); }
static void *esh_heap_realloc(void *memory, size_t size) { return realloc(memory, size); }
static void esh_heap_free(void *memory) { free(memory); }
/* Command-line arguments, read by std.env through extern bindings. */
static int esh_argc;
static char **esh_argv;
__attribute__((weak)) int64_t esh_rt_arg_count(void) { return esh_argc; }
__attribute__((weak)) const char *esh_rt_arg(int64_t index) {
    if (index < 0 || index >= esh_argc) esh_fail("argument index out of range");
    return esh_argv[index];
}
/* Process helpers for std.process and std.env (platform differences live here). */
#ifdef _WIN32
#define ESH_POPEN _popen
#define ESH_PCLOSE _pclose
#else
FILE *popen(const char *command, const char *mode);
int pclose(FILE *stream);
#define ESH_POPEN popen
#define ESH_PCLOSE pclose
#endif
static int64_t esh_exit_status(int status) {
#ifdef _WIN32
    return status;
#else
    if (status == -1) return -1;
    if ((status & 0x7f) == 0) return (status >> 8) & 0xff;
    return 128 + (status & 0x7f);
#endif
}
__attribute__((weak)) int64_t esh_rt_system(const char *command) {
    fflush(NULL);
    return esh_exit_status(system(command));
}
__attribute__((weak)) uint8_t *esh_rt_popen(const char *command) {
    fflush(NULL);
    return (uint8_t *)ESH_POPEN(command, "r");
}
__attribute__((weak)) int64_t esh_rt_pclose(uint8_t *stream) {
    return esh_exit_status(ESH_PCLOSE((FILE *)stream));
}
__attribute__((weak)) const char *esh_rt_os(void) {
#if defined(_WIN32)
    return "windows";
#elif defined(__APPLE__)
    return "macos";
#elif defined(__linux__)
    return "linux";
#elif defined(__FreeBSD__)
    return "freebsd";
#else
    return "unknown";
#endif
}
/* Choices for property tests (std.testing). Every choice is recorded, so a
   failing run can be replayed with smaller choices to shrink it. */
#define ESH_ANY_MAX 4096
static uint64_t esh_any_state = UINT64_C(0x853C49E6748FEA9B);
static int esh_any_replaying;
static uint64_t esh_any_input[ESH_ANY_MAX];
static int64_t esh_any_input_length;
static uint64_t esh_any_record[ESH_ANY_MAX];
static int64_t esh_any_position;
static uint64_t esh_any_random(void) {
    uint64_t z = (esh_any_state += UINT64_C(0x9E3779B97F4A7C15));
    z = (z ^ (z >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)) * UINT64_C(0x94D049BB133111EB);
    return z ^ (z >> 31);
}
/* A choice in 0..bound-1. New choices favor the edges (0 and bound-1). */
__attribute__((weak)) uint64_t esh_rt_any(uint64_t bound) {
    if (bound == 0) return 0;
    uint64_t value;
    if (esh_any_replaying) {
        value = esh_any_position < esh_any_input_length ? esh_any_input[esh_any_position] : 0;
        if (value >= bound) value = bound - 1;
    } else {
        uint64_t roll = esh_any_random();
        if (roll % 16 == 0) value = 0;
        else if (roll % 16 == 1) value = bound - 1;
        else value = esh_any_random() % bound;
    }
    if (esh_any_position < ESH_ANY_MAX) esh_any_record[esh_any_position] = value;
    esh_any_position++;
    return value;
}
/* Time for std.time. */
#ifdef _WIN32
extern __declspec(dllimport) void __stdcall Sleep(unsigned long milliseconds);
#endif
__attribute__((weak)) int64_t esh_rt_time_ns(void) {
    struct timespec now;
    if (!timespec_get(&now, TIME_UTC)) return 0;
    return (int64_t)now.tv_sec * INT64_C(1000000000) + (int64_t)now.tv_nsec;
}
__attribute__((weak)) int64_t esh_rt_monotonic_ns(void) {
#ifdef _WIN32
    return esh_rt_time_ns();
#else
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (int64_t)now.tv_sec * INT64_C(1000000000) + (int64_t)now.tv_nsec;
#endif
}
__attribute__((weak)) void esh_rt_sleep_ns(int64_t nanoseconds) {
    if (nanoseconds <= 0) return;
#ifdef _WIN32
    Sleep((unsigned long)(nanoseconds / 1000000));
#else
    struct timespec wait = { (time_t)(nanoseconds / 1000000000), (long)(nanoseconds % 1000000000) };
    while (nanosleep(&wait, &wait) != 0) {}
#endif
}
/* A seed for std.random: the time mixed with an address (differs per run). */
__attribute__((weak)) uint64_t esh_rt_entropy(void) {
    static int marker;
    uint64_t seed = (uint64_t)esh_rt_time_ns() ^ ((uint64_t)(uintptr_t)&marker << 16) ^ (uint64_t)esh_rt_monotonic_ns();
    esh_any_state ^= seed;
    return esh_any_random();
}
/* The shortest decimal text that reads back as exactly `value` (std.json).
   `out` holds at least 32 bytes; returns the length. */
__attribute__((weak)) int64_t esh_rt_f64_shortest(double value, uint8_t *out) {
    for (int precision = 1; precision <= 17; precision++) {
        snprintf((char *)out, 32, "%.*g", precision, value);
        if (strtod((char *)out, NULL) == value) break;
    }
    return (int64_t)strlen((char *)out);
}
