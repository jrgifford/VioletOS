# USB serial on the Moto G Play 2024

This experimental build dedicates the USB controller to one full-speed FTDI
serial adapter. Normal builds keep USB diagnostics. The Moto G Pure and
QEMU have no host backend. A serial app can be installed separately.

## Bench requirements

Physical enumeration, power and timing still need handset testing. The
build sets the DWC3 data role at startup. It leaves the charger and Type-C
power policy unchanged. **The phone does not supply adapter power.** Use a
separately powered, isolated USB device fixture with appropriate Type-C role
signalling and no VBUS backfeed. A bus-powered adapter alone will not work.

The first driver targets an FT232R (0403:6001), configuration 1, one vendor
interface and 64-byte bulk endpoints 0x81 and 0x02. It uses root port 1,
38,400 baud, 8 data bits, no parity and one stop bit. There is no hub,
termios or runtime role switching support.

## Build and trial

1. Follow the [board prerequisites](README.md#factory-zip-and-extracted-firmware)
   and [development guide](../../docs/developing-on-your-violet.md).
   Install a client on a compatible developer handset while diagnostics
   are available. Turn on Settings › USB access.
2. Build from the repository root with the host flag. The builder requires
   an explicitly non-release, timed image without USB test prompts.
   Rebuild the initfs to include the new Settings permission.

```sh
VIOLET_RELEASE=0 VIOLET_FOGONA_USB_HOST=1 python3 targets/moto-g-play-2024/build.py --timeout-sec 180
```

3. Check `fastboot getvar current-slot` and follow the board guide for a
   temporary RAM trial. **Do not flash a host trial.** After the RAM
   download remove the fastboot cable before attaching the fixture.
   Diagnostics, cable screenshots and USB installs are unavailable until
   the stored image boots again.
4. Exercise a binary serial loopback, including zero and 0xff. Check that
   denying access, locking the phone, switching apps and unplugging the
   fixture end access. Reopen after reconnect. Verify that the stored
   image returns to diagnostics at the end of the trial.

## App interface

Declare `caps: usb-serial` in the manifest. Open
`/dev/violet/usb-serial` with `O_RDWR` in the foreground. The trusted UI asks
for per-app consent, including for apps built into the image. Manage
answers under Settings › Privacy › USB serial port. This permission permits
binary reads **and writes**. No application protocol is interpreted by
the driver.

* The open reserves the port exclusively. A second open gets `EBUSY`.
  The holder can duplicate its descriptor. Another process cannot use it.
* Enumeration is asynchronous. Wait for `POLLOUT` before the first write.
  Writes enqueue up to 64 bytes. Reads return up to 62 payload bytes at
  once, excluding FTDI status. Handle short reads and writes. With
  `O_NONBLOCK`, retry `EAGAIN` after readiness or after the consent prompt.
* A missing backend returns `ENODEV`. A failed enumeration, line error or
  unplug ends the session with `POLLHUP | POLLERR` and `ENODEV`. A lost
  permission or foreground check can return `EACCES`. Close and reopen
  for a new session. Old descriptors never follow a new connection.

## Implementation and checks

The existing Fogona USB worker switches to [xHCI](usb_host.rs) only in the
opt-in image. The worker owns the DMA buffers. The Open Runtime and worker
communicate through [two bounded queues](../../runtime/usb_serial.rs) at
word 256 of the install control and USB phase pages. The worker publishes
readiness for a new claim only after reset and enumeration. At most one
transfer in each direction is outstanding. An idle input does not block
output.

Run `tests/integration/run.sh usb_serial` for the register and DMA model,
queue ownership, binary transport and consent tests. These checks do not
validate physical bus behaviour.
