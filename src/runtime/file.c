static EshList_i64 esh_file_read_bytes(EshStr path_text) {
    char *path = esh_str_to_c(path_text);
    FILE *file = fopen(path, "rb");
    esh_heap_free(path);
    if (!file) esh_fail("could not open file");
    EshList_i64 bytes = esh_list_i64_new();
    int byte;
    while ((byte = fgetc(file)) != EOF) esh_list_i64_add(&bytes, (int64_t)(unsigned char)byte);
    if (ferror(file)) {
        fclose(file);
        esh_list_i64_drop(&bytes);
        esh_fail("could not read file");
    }
    if (fclose(file) != 0) {
        esh_list_i64_drop(&bytes);
        esh_fail("could not close file");
    }
    return bytes;
}
