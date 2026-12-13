/* Bounded NXF1 interpreter. No dynamic command or executable input. */
#include "workflow.h"
static long nx_diagnostic(unsigned op, char *out, size_t cap) {
    if (op == 8)
        return nexos_syscall4(SYS_VFS_LIST,(uintptr_t)"/disk",5,(uintptr_t)out,cap);
    if (op == 9)
        return nexos_syscall5(SYS_AI_CMD,0,(uintptr_t)"",0,(uintptr_t)out,cap);
    unsigned call = op == 6 ? SYS_NET_INFO : op == 7 ? SYS_SVC_LIST : SYS_SYSINFO;
    return nexos_syscall(call,(uintptr_t)out,cap,0);
}
typedef const unsigned char *NxPtr;

static const char *nx_text(NxPtr *pos, NxPtr end) {
    NxPtr start = *pos;
    while (*pos < end) {
        unsigned c = *(*pos)++;
        if (!c) return (const char *)start;
        if (c < 32 || c == 127 || *pos - start > 255) break;
    }
    return NULL;
}

static int nx_run(NxPtr file, size_t size) {
    if (size < 11 || size >= 4096 || u_strncmp((const char *)file,"NXF1",4)) return -1;
    uint32_t crc = 0xffffffffu;
    for (size_t i = 8; i < size; i++) {
        crc ^= file[i];
        for (int j = 0; j < 8; j++)
            crc = (crc >> 1) ^ ((crc & 1) ? 0xedb88320u : 0);
    }
    for (unsigned i = 0; i < 4; i++)
        if (file[4+i] != (unsigned char)(~crc >> (8*i))) return -1;
    unsigned count = file[8], pc = file[9], fields = file[10];
    if (count > 64 || pc >= count || fields > 64) return -1;
    char report[1536];
    NxPtr p = file + 11, end = file + size, steps[64];
    const char *names[64], *values[64], *next[64];
    for (unsigned i = 0; i < fields; i++) {
        names[i] = nx_text(&p,end);
        if (!names[i]) return -1;
        values[i] = NULL;
    }
    for (unsigned i = 0; i < count; i++) {
        if (end-p < 5) return -1;
        steps[i] = p;
        unsigned len = p[3] + 256u*p[4];
        if (p[0] > 11 || (p[1] >= count && p[1] != 255) ||
            (p[2] >= count && p[2] != 255) || len > (unsigned)(end-p-5)) return -1;
        p += 5 + len;
    }
    if (p != end) return -1;
    for (unsigned budget = count; pc != 255; budget--) {
        if (!budget) return -1;
        NxPtr step = steps[pc];
        p = step + 5;
        NxPtr limit = p + step[3] + 256u*step[4];
        pc = step[1];
        unsigned op = step[0];
        if (op == 1 || op == 2) {
            for (unsigned i=0; i<fields; i++) next[i] = op == 2 ? values[i] : NULL;
            while (p < limit) {
                if (limit-p < 2) return -1;
                unsigned dst = *p++, src = *p++;
                if (dst >= fields || (src != 255 && src >= fields)) return -1;
                next[dst] = src == 255 ? nx_text(&p,limit) : values[src];
                if (!next[dst]) return -1;
            }
            for (unsigned i=0; i<fields; i++) values[i] = next[i];
        } else if (op == 3 || op == 11) {
            if (p == limit) return -1;
            unsigned key = *p++;
            const char *rhs = nx_text(&p,limit);
            if (!rhs || key >= fields || !values[key]) return -1;
            const char *lhs = values[key];
            if (op == 11) {
                size_t len = u_strlen(rhs);
                while (*lhs && u_strncmp(lhs,rhs,len)) lhs++;
                if (!*lhs && len) pc = step[2];
            } else if (u_strcmp(lhs,rhs)) pc = step[2];
        } else if (op == 4) {
            const char *msg = nx_text(&p,limit);
            if (!msg || p != limit) return -1;
            u_puts("Error: "); u_puts(msg); u_puts("\n");
            return 1;
        } else if (op >= 5) {
            if (limit-p < 3) return -1;
            unsigned action = *p++, data = *p++;
            const char *name = nx_text(&p,limit);
            if (!name || p != limit || action >= fields || data >= fields || action == data)
                return -1;
            long len = nx_diagnostic(op,report,sizeof report-1);
            if (len < 0 || (size_t)len >= sizeof report) {
                u_puts("Diagnostic failed\n");
                return 1;
            }
            report[len] = 0;
            for (unsigned i=0; i<fields; i++) values[i] = NULL;
            values[action] = name;
            values[data] = report;
        }
        if (p != limit) return -1;
    }
    u_puts("Result\n");
    for (unsigned i=0; i<fields; i++) if (values[i]) {
        u_puts(names[i]); u_puts("="); u_puts(values[i]); u_puts("\n");
    }
    return 0;
}

static void nx_command(const char *path) {
    unsigned char data[4096];
    int status;
    if (!*path) status = nx_run(builtin_flow,sizeof builtin_flow);
    else {
        if (u_strncmp(path,"/disk/",6) && u_strncmp(path,"/ram/",5)) {
            u_puts("Usage: n8n [/disk/FLOW.NXF]\n"); return;
        }
        long n = nexos_syscall4(SYS_VFS_READ,(uintptr_t)path,u_strlen(path),(uintptr_t)data,sizeof data);
        if (n <= 0) { u_puts("Cannot read NXF\n"); return; }
        status = nx_run(data,(size_t)n);
    }
    if (status < 0) u_puts("Invalid NXF or missing field\n");
}
