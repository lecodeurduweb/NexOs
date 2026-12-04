#ifndef NEXOS_APP_H
#define NEXOS_APP_H

/* An application built into the NexOS EL0 shell. Arguments are a single string. */
void nexos_app_main(const char *args, void (*write_text)(const char *));

#endif
