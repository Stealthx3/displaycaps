/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* An X server that hangs up must not end the app with SIGPIPE, nor change how the app gets its own.
 *   sigpipe server SOCKET MS  the server: closes each connection after MS (from IceCaps' x11.c)
 *   sigpipe probe|watch    an app that leaves SIGPIPE alone: it dies of one
 *   sigpipe handler        an app with a handler: none of ours may reach it, all of its own must
 *   sigpipe blocked        an app that blocks it everywhere: one waiting for it must still wait
 * Exit 0: as it should be; 141 in a shell: ended by SIGPIPE; 4: the message says what was wrong. */
#define _GNU_SOURCE
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include "displaycaps.h"

static const char options[] = "{\"deadline_ms\":0}";
static int seen;

static void note(int s) {
  (void)s;
  __atomic_add_fetch(&seen, 1, __ATOMIC_SEQ_CST);
}

static void update(void *user, const dc_snapshot *snapshot, const char *diff) {
  (void)user, (void)snapshot, (void)diff;
}

static int server(const char *path, int ms) {
  struct sockaddr_un a = {.sun_family = AF_UNIX};
  int s = socket(AF_UNIX, SOCK_STREAM, 0);
  strncpy(a.sun_path, path, sizeof a.sun_path - 1);
  if (bind(s, (struct sockaddr *)&a, sizeof a) || listen(s, 64)) return 3;
  puts("ready");
  fflush(stdout);
  for (;;) {
    int c = accept(s, NULL, NULL);
    if (ms) usleep((useconds_t)ms * 1000);
    close(c);
  }
}

static void expect(int want, const char *what) {
  int got = __atomic_load_n(&seen, __ATOMIC_SEQ_CST);
  if (got == want) return;
  fprintf(stderr, "%s: the handler ran %d times, expected %d\n", what, got, want);
  exit(4);
}

static void same(int ok, const char *what) {
  if (ok) return;
  fprintf(stderr, "%s\n", what);
  exit(4);
}

int main(int argc, char **argv) {
  const char *mode = argc > 1 ? argv[1] : "";
  if (!strcmp(mode, "server") && argc == 4) return server(argv[2], atoi(argv[3]));

  struct sigaction mine = {.sa_handler = note}, after;
  sigset_t before, now, one;
  int handler = !strcmp(mode, "handler"), blocked = !strcmp(mode, "blocked");
  if (handler) sigaction(SIGPIPE, &mine, NULL);
  sigemptyset(&one);
  sigaddset(&one, blocked ? SIGPIPE : SIGUSR1);
  pthread_sigmask(SIG_BLOCK, &one, &before);
  pthread_sigmask(SIG_BLOCK, NULL, &before);
  if (blocked) kill(getpid(), SIGPIPE); /* every thread blocks it, so it waits for the process */

  dc_context *ctx = dc_context_new();
  if (strcmp(mode, "watch")) dc_snapshot_free(dc_probe(ctx, NULL, options));
  if (handler) expect(0, "a probe");
  if (strcmp(mode, "probe")) {
    dc_watch *w = dc_watch_new(ctx, NULL, options, DC_WATCH_THREAD, update, NULL);
    usleep(200 * 1000);
    if (handler) {
      expect(0, "a watch");
      kill(getpid(), SIGPIPE);
      usleep(20 * 1000);
      expect(1, "one sent to the app during a watch");
    }
    dc_watch_free(w);
  }
  dc_context_free(ctx);

  if (handler) {
    int p[2];
    if (pipe(p)) return 2;
    close(p[0]);
    same(write(p[1], "", 1) == -1, "the write had to fail");
    expect(2, "one from the app's own write");
    sigaction(SIGPIPE, NULL, &after);
    same(after.sa_handler == note, "the app's handler was changed");
  }
  if (blocked) {
    sigpending(&now);
    same(sigismember(&now, SIGPIPE) == 1, "the app's waiting SIGPIPE was taken");
  }
  pthread_sigmask(SIG_BLOCK, NULL, &now);
  for (int s = 1; s < NSIG; s++)
    same(sigismember(&before, s) == sigismember(&now, s), "the caller's mask was changed");
  return 0;
}
