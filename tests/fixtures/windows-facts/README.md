# Windows display facts

`displaycaps windows-facts` output, without the derived `displays`, for tests that run on every OS.

- `basic-display.json`: a Windows 11 lab guest, read on its signed-in desktop on 31 December 2026. Windows' Basic
  Display adapter drives one virtual display with one mode and no EDID. Its signal timing holds Windows' "not
  specified" marker (4294967294) as sent. Changed afterwards: the monitor's container id is made up, and the
  `ROOT\BASICDISPLAY\0000` driver entry was added by hand in the form the reader now gives (the run didn't list it).

`../windows-capture/basic-display` is a real capture of the same guest, made with `displaycaps capture` on its desktop
later that day and stored as the tool masked it.
