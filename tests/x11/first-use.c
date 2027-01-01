/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* first-use THREADS APP [watch|print]: the first X11 connects of a process, all at once.
 *
 * THREADS threads each probe with a context of their own, or with `watch` keep a watch open for a
 * moment; `print` prints the snapshots. With APP 1 one more thread, the application's own, opens an X11 connection at the same
 * time, APP_DELAY_US microseconds after the start: a probe connects a little after it begins. libXau keeps the path of .Xauthority in a static buffer without a lock, so two threads in it
 * damage the heap; see scripts/x11-first-use.sh. Exit 3: the probe never reached the X server, so
 * the run proves nothing. */
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <xcb/xcb.h>

#include "displaycaps.h"

static pthread_barrier_t start;
static int watching, printing;
static int missed;

static void update(void *user, const dc_snapshot *snapshot, const char *diff) {
  (void)user, (void)snapshot, (void)diff;
}

static void *probe(void *x) {
  const char *options = "{\"deadline_ms\":0}";
  dc_context *ctx = dc_context_new();
  pthread_barrier_wait(&start);
  if (watching) {
    dc_watch *w = dc_watch_new(ctx, NULL, options, DC_WATCH_THREAD, update, NULL);
    usleep(700 * 1000);
    dc_watch_free(w);
  } else {
    dc_snapshot *s = dc_probe(ctx, NULL, options);
    /* Xvfb's only output is called "screen"; without the X server there is no such endpoint. */
    char *json = s ? dc_snapshot_json(s) : NULL;
    if (!json || !strstr(json, "compositor-screen")) __atomic_store_n(&missed, 1, __ATOMIC_SEQ_CST);
    if (json && printing) puts(json);
    dc_string_free(json);
    dc_snapshot_free(s);
  }
  dc_context_free(ctx);
  return x;
}

static void *app(void *x) {
  const char *after = getenv("APP_DELAY_US");
  pthread_barrier_wait(&start);
  if (after) usleep((useconds_t)atoi(after));
  xcb_disconnect(xcb_connect(NULL, NULL));
  return x;
}

int main(int argc, char **argv) {
  if (argc < 3) return 2;
  int n = atoi(argv[1]), with_app = atoi(argv[2]);
  watching = argc > 3 && strcmp(argv[3], "watch") == 0;
  printing = argc > 3 && strcmp(argv[3], "print") == 0;
  pthread_t t[65];
  if (n < 1 || n > 64) return 2;
  pthread_barrier_init(&start, NULL, (unsigned)(n + with_app));
  for (int i = 0; i < n; i++) pthread_create(&t[i], NULL, probe, NULL);
  if (with_app) pthread_create(&t[n], NULL, app, NULL);
  for (int i = 0; i < n + with_app; i++) pthread_join(t[i], NULL);
  return missed ? 3 : 0;
}
