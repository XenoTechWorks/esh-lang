/* Freestanding builds call these hooks; define them with `export func`. */
void esh_panic(const char *message);
uint8_t *esh_alloc_bytes(uintptr_t size);
uint8_t *esh_realloc_bytes(uint8_t *memory, uintptr_t size);
void esh_free_bytes(uint8_t *memory);
@@WEAK_PANIC@@
static void esh_fail(const char *message) { esh_panic(message); __builtin_trap(); }
static void *esh_heap_alloc(size_t size) {
    uint8_t *memory = esh_alloc_bytes((uintptr_t)size);
    if (memory) for (size_t i = 0; i < size; i++) memory[i] = 0;
    return memory;
}
static void *esh_heap_realloc(void *memory, size_t size) { return esh_realloc_bytes((uint8_t *)memory, (uintptr_t)size); }
static void esh_heap_free(void *memory) { if (memory) esh_free_bytes((uint8_t *)memory); }
