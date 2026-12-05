#include "nexos_app.h"

#include <stddef.h>
#include <stdint.h>

extern long nexos_syscall(uint64_t number, uint64_t a0, uint64_t a1, uint64_t a2);

static void write_text(const char *text) {
    size_t length = 0;
    while (text[length]) {
        ++length;
    }
    nexos_syscall(0, 1, (uint64_t)(uintptr_t)text, length);
}

void user_main(void) {
    nexos_app_main("", write_text);
}
