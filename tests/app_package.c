#include "nexos_app.h"
#include <stdint.h>

extern long nexos_syscall(uint64_t number, uint64_t a0, uint64_t a1, uint64_t a2);

void nexos_app_main(const char *args, void (*write_text)(const char *)) {
    (void) args;
    if (nexos_syscall(10, 0, 0, 0) == -13 && nexos_syscall(28, 0, 0, 0) == -13) {
        write_text("NexOS app: restricted EL0 verified\n");
    }
}
