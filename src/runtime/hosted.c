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
/* Writes `digits` (significant digits, no point) times 10^exponent in
   printf %g style with precision `precision`, sign included. */
static int64_t esh_rt_g_style(uint8_t *out, int negative, char *digits, int exponent, int precision) {
    char *o = (char *)out;
    int n = (int)strlen(digits);
    while (n > 1 && digits[n - 1] == '0') digits[--n] = 0;
    if (negative) *o++ = '-';
    if (exponent < -4 || exponent >= precision) {
        *o++ = digits[0];
        if (n > 1) {
            *o++ = '.';
            memcpy(o, digits + 1, (size_t)(n - 1));
            o += n - 1;
        }
        o += sprintf(o, "e%c%02d", exponent < 0 ? '-' : '+', exponent < 0 ? -exponent : exponent);
    } else if (exponent < 0) {
        *o++ = '0';
        *o++ = '.';
        for (int k = 0; k < -exponent - 1; k++) *o++ = '0';
        memcpy(o, digits, (size_t)n);
        o += n;
    } else {
        for (int k = 0; k <= exponent; k++) *o++ = k < n ? digits[k] : '0';
        if (n > exponent + 1) {
            *o++ = '.';
            memcpy(o, digits + exponent + 1, (size_t)(n - exponent - 1));
            o += n - exponent - 1;
        }
    }
    *o = 0;
    return (int64_t)(o - (char *)out);
}

/* Whether digits x 10^exponent (with sign) reads back as `value`. */
static int esh_rt_reads_back(double value, int negative, const char *digits, int exponent) {
    char text[48];
    snprintf(text, sizeof text, "%s0.%se%d", negative ? "-" : "", digits, exponent + 1);
    return strtod(text, NULL) == value;
}

/* The shortest decimal text that reads back as exactly `value`, in %g
   style (std.json, std.text). Each precision tries the correctly rounded
   digits and, when those miss, the neighbour on the value's side: next
   to a power of two the interval that reads back is lopsided, so the
   nearer neighbour can miss while the other one hits (2^-24 is
   5.960464477539063e-8, not 5.9604644775390625e-8). `out` holds at least
   32 bytes; returns the length. */
__attribute__((weak)) int64_t esh_rt_f64_shortest(double value, uint8_t *out) {
    if (value != value || value - value != 0) {
        snprintf((char *)out, 32, "%g", value);
        return (int64_t)strlen((char *)out);
    }
    int negative = value < 0 || (value == 0 && 1 / value < 0);
    double magnitude = negative ? -value : value;
    for (int precision = 1; precision <= 17; precision++) {
        char text[40], digits[24];
        snprintf(text, sizeof text, "%.*e", precision - 1, magnitude);
        int n = 0;
        char *p = text;
        for (; *p && *p != 'e'; p++) if (*p != '.') digits[n++] = *p;
        digits[n] = 0;
        int exponent = atoi(p + 1);
        if (esh_rt_reads_back(value, negative, digits, exponent)) return esh_rt_g_style(out, negative, digits, exponent, precision);
        if (magnitude == 0) continue;
        /* Step the last digit toward the value. */
        double rounded = strtod(text, NULL);
        if (rounded < magnitude) {
            int k = n - 1;
            while (k >= 0 && digits[k] == '9') digits[k--] = '0';
            if (k < 0) {
                /* 99..9 + 1 = 100..0: one more power of ten. */
                digits[0] = '1';
                exponent++;
            } else {
                digits[k]++;
            }
        } else {
            int k = n - 1;
            while (k >= 0 && digits[k] == '0') digits[k--] = '9';
            digits[k]--;
            if (digits[0] == '0') {
                /* 100..0 - 1 = 099..9: one power of ten less. */
                memmove(digits, digits + 1, (size_t)n);
                exponent--;
                if (n == 1) continue;
            }
        }
        if (esh_rt_reads_back(value, negative, digits, exponent)) return esh_rt_g_style(out, negative, digits, exponent, precision);
    }
    snprintf((char *)out, 32, "%.17g", value);
    return (int64_t)strlen((char *)out);
}

