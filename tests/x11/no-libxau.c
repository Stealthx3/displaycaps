/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* Preloaded in front of libXau: ends the process with 99 as soon as anything asks libXau for the
 * authorization file or an entry of it. Turns the rare crash into a certain failure. With
 * LIBXAU_ONE_THREAD set the first thread that asks is let through (told there is no entry), as an app
 * that uses X11 itself does; a second thread ends the process. */
#define _GNU_SOURCE
#include <stddef.h>
#include <stdlib.h>
#include <unistd.h>

static int first;

static void *asked(void) {
  static const char text[] = "libXau was asked\n";
  int me = gettid(), none = 0;
  if (getenv("LIBXAU_ONE_THREAD") &&
      (__atomic_compare_exchange_n(&first, &none, me, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST) || none == me))
    return NULL;
  if (write(2, text, sizeof text - 1) < 0) _exit(98);
  _exit(99);
}

char *XauFileName(void) { return asked(); }
void *XauGetBestAuthByAddr(void) { return asked(); }
void *XauGetAuthByAddr(void) { return asked(); }
void *XauReadAuth(void *file) { (void)file; return asked(); }
