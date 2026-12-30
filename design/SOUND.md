# Sound: one mixer, and Windows' way in to it

2026-12-29. What there was: one ring of sixteen-bit samples, given to one
program at a time through a file called `audio`, which had to hold 85 ms
before it began; no interrupt from the sound chip, no mixing; and no
Windows sound interface at all - `winmm` said there was no device and
`CoCreateInstance(MMDeviceEnumerator)` that there was no such class.

## Who asks, and for what

Read off the callers (GUIDs and strings in the binaries, Chromium's
source):

| | FMOD in UnityPlayer | Wwise 2025.1 | Chromium |
|---|---|---|---|
| finds | default device, list, `IMMEndpoint` | default device, by id | list, default, by id |
| reads | friendly name, form factor, interface name | `DeviceFormat`, friendly name | friendly name, container id |
| plays | `IAudioClient`, event | `IAudioClient2`, event | `IAudioClient3`, event, `IAudioClock` |
| besides | `AvSetMmThreadCharacteristicsA`, waveOut and DirectSound as fallbacks | sessions, notifications, spatial sound if there is any | session events, session and channel volume |

All of them play in shared mode, in the format `GetMixFormat` gives, and
refill when an event is set. So that path is the one that has to be good.

## The shape

    program      GetBuffer .. ReleaseBuffer    any format, any rate
       |            convert, resample          (mmdevapi.dll, its own time)
       v
    shared ring, 48 kHz, two channels, 32 bits   one a stream, the
       |                                         program's own section
       v  every 10 ms, in the sound chip's interrupt
    the kernel adds the streams up, 16 bits -> the chip's ring

**The kernel adds; the program converts.** Everything that depends on what
a program sends - formats, channels, rates - is done in the program, with
vector registers and on its own time. The kernel reads one format, in
integers (it has no floating point), and any bits at all are a valid
sample. A sample is 1.0 = 2^27, so sixteen full-scale streams add up
without wrapping and are cut only at the end.

**Nothing is written by a system call.** The ring is a section the program
makes and hands over; the kernel holds its frames for as long as the
stream lives, so there is nothing to unmap under it. The program says how
much it has written and the kernel how much it has taken, a counter each.
The kernel keeps its own copy of its counter and never believes the
other: more written than the ring holds is the ring, and no more.

**The chip's interrupt mixes.** 480 frames every 10 ms, straight in the
handler. A thread would have to be scheduled first, and then the sound
would hang on what else is running. The work is bounded: at most 64 streams, 32 of
them one program's. The mix goes in just ahead of what is playing, by a
margin (3 ms, and more whenever it is found to be too little) and what the
chip reads ahead, not a whole buffer, so a sample taken is heard 4 to 15 ms
later. What has been played is
cleared, so an interrupt that comes too late is a gap and never a loop.
Without the interrupt - no MSI, or one that does not come - whoever waits
for the next period looks at the chip's position instead.

**Nobody pays for silence.** The chip runs while a stream does, and two
seconds after - unless the song is on, below.

**A program's event.** Events live in the program, in kernel32, so the
kernel cannot set one. A thread of mmdevapi's sleeps in the kernel until a
period has been mixed, then sets the events of its streams. It, and a
thread that asks through `avrt.dll` or for time-critical priority, is
*urgent*: next on its core when it wakes. Such threads get half of a core
between them, counted over each 10 ms, and past that wait their turn like
any other, so asking for it gives nobody the machine.

## What programs see

One endpoint, "Speakers", when the codec has a way out, and none
otherwise; no microphone. The mix format is 32-bit float, two channels,
48 kHz; the period is 10 ms, and the only one (`IAudioClient3` says 480 to
480, as Windows does for the sound chip in this laptop); the smallest
buffer is 1056 frames, Windows' 22 ms. The errors, the order of checks and
the numbers were asked of Windows 11 and are held to it by
`apitest only audio nowrite`, which plays silence.

Volumes are three: the stream's channels and its session's, multiplied and
given to the kernel for each stream, and the endpoint's, which is the
machine's (`audio volume` at the prompt sets it too). All of them glide over a period, so that turning one does not
click.

`waveOut` (`winmm`) is a second way in to the same streams: a thread for
each open device feeds the buffers it was given and calls back when one is
played.

Refused, in the log and in the words Windows has: exclusive mode (as when
the user has turned it off), loopback, hardware offload, rate adjustment,
spatial sound, device topology.

## Measured

In the emulator, the chip's output written to a file and compared with
what was sent (`PLAYTEST.EXE`, `tools/wavcheck.py`): tones at 48, 44.1 and
22.05 kHz, from two programs at once, by WASAPI and by `waveOut`, come out
at the loudness they went in with and nothing else above -98 dB, which is
what sixteen bits leave. Events come 10.0 ms apart, 2 to 4 ms off at the
worst, and with two spinning threads on every core as well; nothing ran
dry. A frame is heard 39 to 42 ms after it is written, of which 22 are the
program's own buffer. The mixer takes 61 us of every 10 ms there;
`audio mixer` at the prompt says what it is on any machine.

Unity's player (FMOD) opens one stream of 48 kHz, 16 bit stereo with a buffer
of 1920 frames, and asks how much is left instead of waiting for events. The
log has a line when a stream first starts and one when it ends, with the
frames it was short of; the last period of any sound counts among them.

## The song

`audio song on` at the prompt. The chip's ring is 2.56 s long, the mixer
needs a few hundredths of it, and the chip reads it whether or not any core
is alive. So a song is kept 1.2 s ahead of what is playing and pushed on ten
times a second by whichever core has nothing to do. If the whole machine
stops, nobody pushes, and it is heard, round and round, until the power is
off (`kernel/src/song.rs`).

It is eight chords of 160 ms: a hail of three rising notes, how it ended
(froze, panicked, faulted), and up to six things it did before that, newest
first, taken from the trace. `python3 -I tools/songear.py <recording>` names
them, from the emulator's file or a phone.

In the emulator, with every core stopped by `crash freeze`: heard 1.2 s
later and every 2.56 s from then on, and read back without a mistake - after
`ls` it said files, after a question to a web server programs, talk and
network. With 3,225 + 242 checks and a download running instead, it was
pushed 476 times, never more than 108 ms apart, and never heard. A push
takes 42 us.

It says that the *machine* stopped. One core stuck among others that are
well is not heard: they push. It knows the last tenth of a second before the
end only as far as somebody pushed in it. And it needs the chip to go on
reading when the cores are stopped, which is for the laptop to show.

The idea is Sean's and an agent's told to look in science fiction: Rocky,
who speaks in chords, and Hanus, who walks back through what happened.

## Not done

- The output is 48 kHz and sixteen bits. The codec can do more.
- What adds up to more than full scale is cut, where Windows has a limiter.
- Plugging in headphones while something plays does not move the sound to
  them, and `IMMNotificationClient` is never called.
- No recording of any kind.
