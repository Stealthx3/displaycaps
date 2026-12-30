// SPDX-License-Identifier: LGPL-2.1-or-later
/* Idle-cost check for scripts/gate-examples.sh (refinement C-23). Counts the process's voluntary
   context switches (wake-ups) per thread over 10 s of an idle watch: the probe thread, the watch
   loop, the event sources and the C forwarder. */
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "displaycaps.h"
static void cb(void *u, const dc_snapshot *s, const char *d) { (void)u; (void)s; (void)d; }
static long sample(char names[][32], long *per, int *n) {
  DIR *d = opendir("/proc/self/task"); struct dirent *e; long total = 0; *n = 0;
  while ((e = readdir(d))) {
    if (e->d_name[0] == '.') continue;
    char p[300], line[256]; snprintf(p, sizeof p, "/proc/self/task/%s/status", e->d_name);
    FILE *f = fopen(p, "r"); if (!f) continue;
    char name[32] = ""; long v = 0;
    while (fgets(line, sizeof line, f)) {
      if (!strncmp(line, "Name:", 5)) sscanf(line + 5, "%31s", name);
      if (!strncmp(line, "voluntary_ctxt_switches:", 24)) v = atol(line + 24);
    }
    fclose(f); strcpy(names[*n], name); per[*n] = v; (*n)++; total += v;
  }
  closedir(d); return total;
}
int main(void) {
  dc_context *c = dc_context_new();
  dc_watch *w = dc_watch_new(c, "{\"layers\":[\"sink_chain\",\"kernel_driver\",\"environment\"]}", NULL, DC_WATCH_THREAD, cb, NULL);
  if (!w) { fprintf(stderr, "watch: %s\n", dc_last_error()); return 1; }
  sleep(3);
  char n0[64][32], n1[64][32]; long a[64], b[64]; int na, nb;
  long t0 = sample(n0, a, &na); sleep(10); long t1 = sample(n1, b, &nb);
  for (int i = 0; i < nb; i++) {
    long before = 0; for (int j = 0; j < na; j++) if (!strcmp(n0[j], n1[i])) before = a[j];
    printf("  %-24s %6.1f/s\n", n1[i], (b[i] - before) / 10.0);
  }
  double rate = (t1 - t0) / 10.0;
  printf("idle wake-ups: %.1f/s\n", rate);
  dc_watch_free(w); dc_context_free(c);
  return rate < 10.0 ? 0 : 2; /* the budget: fewer than 10 idle wake-ups a second */
}
