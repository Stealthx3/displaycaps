/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* Preloaded in front of libXau: ends the process with 99 as soon as anything asks libXau for the
 * authorization file or an entry of it. Turns the rare crash into a certain failure. */
#include <unistd.h>

static void *asked(void) {
  static const char text[] = "libXau was asked\n";
  if (write(2, text, sizeof text - 1) < 0) _exit(98);
  _exit(99);
}

char *XauFileName(void) { return asked(); }
void *XauGetBestAuthByAddr(void) { return asked(); }
void *XauGetAuthByAddr(void) { return asked(); }
void *XauReadAuth(void *file) { (void)file; return asked(); }
