/* The runner `esh test` links into programs built from test blocks. */
#ifndef _WIN32
#include <fcntl.h>
#include <unistd.h>
#endif
typedef struct { const char *name; void (*run)(void); int64_t cases; } EshTest;
static void esh_services_reset(void);
static int esh_test_quiet_fd = -1;
/* Hide the test's own output while shrinking reruns it many times. */
static void esh_test_quiet(bool quiet) {
#ifndef _WIN32
    fflush(stdout);
    if (quiet && esh_test_quiet_fd < 0) {
        int sink = open("/dev/null", O_WRONLY);
        if (sink < 0) return;
        esh_test_quiet_fd = dup(1);
        dup2(sink, 1);
        close(sink);
    } else if (!quiet && esh_test_quiet_fd >= 0) {
        dup2(esh_test_quiet_fd, 1);
        close(esh_test_quiet_fd);
        esh_test_quiet_fd = -1;
    }
#else
    (void)quiet;
#endif
}
/* Run once; true if it passed. */
static bool esh_test_try(void (*run)(void)) {
    esh_any_position = 0;
    esh_services_reset();
    esh_test_active = 1;
    if (setjmp(esh_test_jump)) return false;
    run();
    esh_test_active = 0;
    fflush(stdout);
    return true;
}
static bool esh_test_replay(void (*run)(void), const uint64_t *choices, int64_t length) {
    esh_any_replaying = 1;
    memcpy(esh_any_input, choices, (size_t)length * sizeof(uint64_t));
    esh_any_input_length = length;
    return esh_test_try(run);
}
/* Shortlex order: fewer choices first, then smaller ones. */
static bool esh_test_smaller(const uint64_t *a, int64_t a_length, const uint64_t *b, int64_t b_length) {
    if (a_length != b_length) return a_length < b_length;
    for (int64_t i = 0; i < a_length; i++) if (a[i] != b[i]) return a[i] < b[i];
    return false;
}
/* Shrink the failing choices in esh_any_record: try deleting each choice and
   making it smaller, keeping any change that still fails. */
static int64_t esh_test_shrink(void (*run)(void), uint64_t *best, char *message, size_t message_size) {
    int64_t best_length = esh_any_position < ESH_ANY_MAX ? esh_any_position : ESH_ANY_MAX;
    memcpy(best, esh_any_record, (size_t)best_length * sizeof(uint64_t));
    static uint64_t candidate[ESH_ANY_MAX];
    int attempts = 0;
    bool improved = true;
    esh_test_quiet(true);
    while (improved && attempts < 4000) {
        improved = false;
        for (int64_t i = 0; i < best_length && attempts < 4000; i++) {
            for (int kind = 0; kind < 4 && !improved; kind++) {
                int64_t length = best_length;
                memcpy(candidate, best, (size_t)best_length * sizeof(uint64_t));
                if (kind == 0) {
                    for (int64_t j = i; j + 1 < length; j++) candidate[j] = candidate[j + 1];
                    length--;
                } else if (kind == 1) {
                    if (candidate[i] == 0) continue;
                    candidate[i] = 0;
                } else if (kind == 2) {
                    if (candidate[i] < 2) continue;
                    candidate[i] /= 2;
                } else {
                    if (candidate[i] == 0) continue;
                    candidate[i] -= 1;
                }
                attempts++;
                if (esh_test_replay(run, candidate, length)) continue;
                int64_t used = esh_any_position < ESH_ANY_MAX ? esh_any_position : ESH_ANY_MAX;
                if (!esh_test_smaller(esh_any_record, used, best, best_length)) continue;
                memcpy(best, esh_any_record, (size_t)used * sizeof(uint64_t));
                best_length = used;
                snprintf(message, message_size, "%s", esh_test_message);
                improved = true;
            }
        }
    }
    esh_test_quiet(false);
    return best_length;
}
static int esh_run_tests(const EshTest *tests, int count, int argc, char **argv) {
    const char *filter = argc > 1 ? argv[1] : NULL;
    const char *seed_text = getenv("ESH_TEST_SEED");
    uint64_t base_seed = seed_text ? strtoull(seed_text, NULL, 10) : 0;
    int passed = 0, failed = 0;
    static uint64_t best[ESH_ANY_MAX];
    static char message[2048];
    for (int t = 0; t < count; t++) {
        const EshTest *test = &tests[t];
        if (filter && !strstr(test->name, filter)) continue;
        int64_t cases = test->cases > 0 ? test->cases : 1;
        bool ok = true;
        int64_t failing_case = 0;
        for (int64_t c = 0; c < cases && ok; c++) {
            esh_any_replaying = 0;
            esh_any_state = base_seed * UINT64_C(0x2545F4914F6CDD1D) + (uint64_t)c + 1;
            if (!esh_test_try(test->run)) {
                ok = false;
                failing_case = c;
            }
        }
        if (ok) {
            passed++;
            printf("test %s ... ok\n", test->name);
            continue;
        }
        failed++;
        snprintf(message, sizeof message, "%s", esh_test_message);
        if (test->cases > 0) {
            int64_t length = esh_test_shrink(test->run, best, message, sizeof message);
            printf("test %s ... FAILED (case %" PRId64 " of %" PRId64 ", seed %" PRIu64 ")\n",
                   test->name, failing_case + 1, test->cases, base_seed);
            printf("  smallest failing input, replayed:\n");
            fflush(stdout);
            esh_test_replay(test->run, best, length);
        } else {
            printf("test %s ... FAILED\n", test->name);
        }
        printf("  %s\n", message);
        fflush(stdout);
    }
    printf("\ntest result: %s. %d passed; %d failed\n", failed ? "FAILED" : "ok", passed, failed);
    return failed ? 1 : 0;
}
