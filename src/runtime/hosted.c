static void esh_fail(const char *message) { fprintf(stderr, "ESH runtime error: %s\n", message); exit(1); }
static void esh_fail_str(EshStr message) {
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
