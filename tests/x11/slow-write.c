/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* Preloaded: libxcb's write comes 20 ms late. libxcb looks at the socket before it writes, so only a
 * server that hangs up in between costs the app a SIGPIPE; this makes the moment long enough to be
 * met every time. */
#define _GNU_SOURCE
#include <sys/syscall.h>
#include <sys/uio.h>
#include <unistd.h>

ssize_t writev(int fd, const struct iovec *v, int n) {
  usleep(20 * 1000);
  return syscall(SYS_writev, fd, v, n);
}
