CAPTURING THE GSP TRACE
=======================

Everything here runs from this stick.  Nothing is installed and nothing
on the computer's own disks is written to.

1.  Boot the computer from this stick.  At the Ventoy menu pick
    Fedora-Workstation-Live-45.

2.  Fedora's own boot menu comes up next, with a countdown.  Press any
    key to stop the countdown, then press  e  to edit the entry.

3.  Find the long line that starts with  linux  (it mentions vmlinuz).
    Go to the end of that line and add a space and then:

        modprobe.blacklist=nouveau

    This is the step that decides whether the capture is worth
    anything.  Without it the graphics driver loads during boot, before
    the tracer is running, and the trace comes back nearly empty.

    Press Ctrl-X to boot.

4.  At the welcome screen choose "Try Fedora", not Install.

5.  Open a terminal.  Press the Super key (Windows key), type
    "terminal", press Enter.

6.  Run this one line, as one line:

        su -c 'mkdir -p /mnt/v && mount $(losetup -f --show /dev/sda1) /mnt/v && bash /mnt/v/capture-trace.sh'

    Why it looks like that: Ventoy keeps the USB partition claimed while
    it is serving the ISO you booted, so mounting it the ordinary way is
    refused ("Can't open blockdev").  Going through a loop device opens
    the same partition without claiming it, and works.

    The loop device is created fresh on each boot, so the mount and the
    script have to run in the same session - that is why this is one line
    and not three.

    If /dev/sda1 is not the stick, find it with:

        lsblk -o NAME,SIZE,LABEL,FSTYPE

7.  The script does the rest - it checks the kernel, starts the
    tracer, loads the graphics driver, waits, stops the tracer, and
    writes everything back onto this stick in a folder called
    gsp-trace.  It takes about a minute and prints "done" at the end.

    The screen may flicker or go dark when the driver loads.  If it
    does, leave it alone for two minutes - the script keeps running
    without the screen and writes its own log to the stick, so the
    capture still completes.

8.  Shut down, plug this stick into the Windows machine, and say the
    trace is back.


IF THE SCRIPT STOPS AND SAYS SOMETHING
--------------------------------------

"nouveau is already loaded" means step 3 did not take.  Reboot and do
it again.

"this kernel has no mmiotrace" means this Fedora image cannot do the
capture and a different distribution is needed.

Anything else: the whole run is logged to gsp-trace/capture-log.txt on
this stick.  Bring it back as it is.


THE OTHER FILE ON THIS STICK
----------------------------

muninn-stick.img is the image that puts Muninn back on this stick
afterwards, so it does not need downloading again.  Write it with
Rufus, then run tools/stick.py from the repo.
