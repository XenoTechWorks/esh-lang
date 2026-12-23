#define ESH_STRINGIFY2(x) #x
#define ESH_STRINGIFY(x) ESH_STRINGIFY2(x)
#define ESH_SYMBOL(name) ESH_STRINGIFY(__USER_LABEL_PREFIX__) name
static int64_t esh_add(int64_t a, int64_t b) {
    if ((b > 0 && a > INT64_MAX-b) || (b < 0 && a < INT64_MIN-b)) esh_fail("integer overflow");
    return a+b;
}
static int64_t esh_sub(int64_t a, int64_t b) {
    if ((b < 0 && a > INT64_MAX+b) || (b > 0 && a < INT64_MIN+b)) esh_fail("integer overflow");
    return a-b;
}
static int64_t esh_mul(int64_t a, int64_t b) {
    if (a > 0 ? (b > 0 ? a > INT64_MAX/b : b < INT64_MIN/a) :
        (a < 0 ? (b > 0 ? a < INT64_MIN/b : b < 0 && a < INT64_MAX/b) : false)) esh_fail("integer overflow");
    return a*b;
}
static int64_t esh_div(int64_t a, int64_t b) {
    if (!b) esh_fail("division by zero");
    if (a == INT64_MIN && b == -1) esh_fail("integer overflow");
    return a/b;
}
static int64_t esh_rem(int64_t a, int64_t b) {
    if (!b) esh_fail("division by zero");
    if (a == INT64_MIN && b == -1) return 0;
    return a%b;
}
static int64_t esh_neg(int64_t a) {
    if (a == INT64_MIN) esh_fail("integer overflow");
    return -a;
}
static size_t esh_strlen(const char *value) { size_t n = 0; while (value[n]) n++; return n; }
static bool esh_bytes_eq(const uint8_t *a, const uint8_t *b, int64_t length) {
    for (int64_t i = 0; i < length; i++) if (a[i] != b[i]) return false;
    return true;
}
/* A str from a NUL-terminated C string (C results, unsafe Ptr<u8>.as_str()). */
static EshStr esh_str_from_c(const char *text) {
    if (!text) esh_fail("null C string");
    size_t length = esh_strlen(text);
    if (length > INT64_MAX) esh_fail("string length exceeds i64 range");
    return (EshStr){ (const uint8_t *)text, (int64_t)length };
}
/* A str from a pointer and a length (unsafe Ptr<u8>.as_str(length)). */
static EshStr esh_str_from_parts(const uint8_t *data, int64_t length) {
    if (length < 0) esh_fail("string length must not be negative");
    if (!data && length) esh_fail("null pointer dereference");
    return (EshStr){ data ? data : (const uint8_t *)"", length };
}
/* A NUL-terminated heap copy for a C function; the caller frees it. */
static char *esh_str_to_c(EshStr text) {
    if ((uint64_t)text.len >= SIZE_MAX) esh_fail("string too long for C");
    char *copy = esh_heap_realloc(NULL, (size_t)text.len + 1);
    if (!copy) esh_fail("allocation failed");
    for (int64_t i = 0; i < text.len; i++) copy[i] = (char)text.ptr[i];
    copy[text.len] = 0;
    return copy;
}
static bool esh_str_eq(EshStr a, EshStr b) {
    return a.len == b.len && (a.ptr == b.ptr || esh_bytes_eq(a.ptr, b.ptr, a.len));
}
static int64_t esh_str_byte_at(EshStr value, int64_t index) {
    if (index < 0 || index >= value.len) esh_fail("string byte index out of bounds");
    return (int64_t)value.ptr[index];
}
static EshStr esh_str_slice(EshStr value, int64_t start, int64_t end) {
    if (start < 0 || end < start || end > value.len) esh_fail("string slice out of bounds");
    return (EshStr){ value.ptr + start, end - start };
}
static bool esh_str_slice_eq(EshStr value, int64_t start, int64_t length, EshStr expected) {
    if (start < 0 || length < 0 || start > value.len || length > value.len - start)
        esh_fail("string slice out of bounds");
    return length == expected.len && esh_bytes_eq(value.ptr + start, expected.ptr, length);
}
static bool esh_str_starts_with(EshStr value, EshStr prefix) {
    return prefix.len <= value.len && esh_bytes_eq(value.ptr, prefix.ptr, prefix.len);
}
static bool esh_str_ends_with(EshStr value, EshStr suffix) {
    return suffix.len <= value.len && esh_bytes_eq(value.ptr + value.len - suffix.len, suffix.ptr, suffix.len);
}
static int64_t esh_str_find(EshStr value, EshStr needle) {
    if (needle.len > value.len) return -1;
    for (int64_t i = 0; i + needle.len <= value.len; i++)
        if (esh_bytes_eq(value.ptr + i, needle.ptr, needle.len)) return i;
    return -1;
}
static bool esh_str_contains(EshStr value, EshStr needle) { return esh_str_find(value, needle) >= 0; }
static int64_t esh_index(int64_t index, int64_t length) {
    if (index < 0 || index >= length) esh_fail("array index out of bounds");
    return index;
}
static void *esh_alloc(int64_t count, size_t size) {
    if (count <= 0) esh_fail("allocation count must be positive");
    if ((uint64_t)count > SIZE_MAX / size) esh_fail("allocation size overflow");
    void *memory = esh_heap_alloc((size_t)count * size);
    if (!memory) esh_fail("allocation failed");
    return memory;
}
static void *esh_realloc(void *memory, int64_t count, size_t size) {
    if (count <= 0) esh_fail("allocation count must be positive");
    if ((uint64_t)count > SIZE_MAX / size) esh_fail("allocation size overflow");
    void *resized = esh_heap_realloc(memory, (size_t)count * size);
    if (!resized) esh_fail("allocation failed");
    return resized;
}
static uint64_t esh_hash_u64(uint64_t x) {
    x += UINT64_C(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)) * UINT64_C(0x94D049BB133111EB);
    return x ^ (x >> 31);
}
static uint64_t esh_hash_f64(double value) {
    union { double f; uint64_t u; } bits;
    bits.f = value == 0.0 ? 0.0 : value;
    return esh_hash_u64(bits.u);
}
static uint64_t esh_hash_str(EshStr text) {
    uint64_t hash = UINT64_C(0xCBF29CE484222325);
    for (int64_t i = 0; i < text.len; i++) { hash ^= text.ptr[i]; hash *= UINT64_C(0x100000001B3); }
    return esh_hash_u64(hash);
}
static void esh_ptr_check(const void *pointer) {
    if (!pointer) esh_fail("null pointer dereference");
}
typedef struct {
    int64_t *data;
    int64_t length;
    int64_t capacity;
} EshList_i64;
static EshList_i64 esh_list_i64_new(void) {
    return (EshList_i64){ .data = NULL, .length = 0, .capacity = 0 };
}
static void esh_list_i64_drop(EshList_i64 *list) {
    esh_heap_free(list->data);
    list->data = NULL;
    list->length = 0;
    list->capacity = 0;
}
static void esh_list_i64_grow(EshList_i64 *list) {
    int64_t capacity = list->capacity == 0 ? 4 : esh_mul(list->capacity, 2);
    if ((uint64_t)capacity > SIZE_MAX / sizeof(int64_t)) esh_fail("list capacity overflow");
    int64_t *data = esh_heap_realloc(list->data, (size_t)capacity * sizeof(int64_t));
    if (!data) esh_fail("list allocation failed");
    list->data = data;
    list->capacity = capacity;
}
static void esh_list_i64_add(EshList_i64 *list, int64_t value) {
    if (list->length == list->capacity) esh_list_i64_grow(list);
    list->data[list->length++] = value;
}
static int64_t esh_list_i64_get(const EshList_i64 *list, int64_t index) {
    if (index < 0 || index >= list->length) esh_fail("list index out of bounds");
    return list->data[index];
}
static void esh_list_i64_set(EshList_i64 *list, int64_t index, int64_t value) {
    if (index < 0 || index >= list->length) esh_fail("list index out of bounds");
    list->data[index] = value;
}
static int64_t esh_list_i64_pop(EshList_i64 *list) {
    if (list->length == 0) esh_fail("cannot pop an empty list");
    return list->data[--list->length];
}
static void esh_list_i64_clear(EshList_i64 *list) {
    list->length = 0;
}
static bool esh_list_i64_slice_eq(const EshList_i64 *list, int64_t start,
                                  int64_t length, EshStr expected) {
    if (start < 0 || length < 0 || start > list->length || length > list->length - start)
        esh_fail("byte-list slice out of bounds");
    if (length != expected.len) return false;
    for (int64_t index = 0; index < length; index++) {
        int64_t byte = list->data[start + index];
        if (byte < 0 || byte > 255 || byte != (int64_t)expected.ptr[index]) return false;
    }
    return true;
}
