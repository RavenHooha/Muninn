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

6.  Run these two lines:

        sudo -i
        bash /run/media/liveuser/Ventoy/capture-trace.sh

    If that path is not found, the stick mounted somewhere else.  Run
    this to find it, then use the path it prints:

        ls -d /run/media/*/*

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
