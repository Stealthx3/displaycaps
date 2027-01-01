/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* Preloaded: connecting to a local socket takes 20 ms longer, so a server that hangs up at once has
 * done so before the first write. Turns a SIGPIPE that comes now and then into a certain one. */
#define _GNU_SOURCE
#include <sys/socket.h>
#include <sys/syscall.h>
#include <unistd.h>

int connect(int fd, const struct sockaddr *a, socklen_t len) {
  int r = (int)syscall(SYS_connect, fd, a, len);
  if (r == 0 && a->sa_family == AF_UNIX) usleep(20 * 1000);
  return r;
}
