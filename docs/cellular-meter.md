# Meter for Moto G Play 2024

[Meter](https://github.com/nskpaun/VioletMeter) is an optional built-in app. Clone it separately, link its ignored `sdk` path to this checkout and set `VIOLET_METER_DIR` to its absolute path when running the normal Fogona build. Use a fresh initfs. The default build has no Meter packet hook. A later flash without Meter support removes enforcement.

The user grants and revokes access in **Settings → Mobile data → Allow Meter to control data**. Settings needs its image identity, foreground focus and Wi-Fi administrator capability. Recent cable touches cannot grant or revoke permission. Only Meter from the image can use the delegated switch. It gets no Wi-Fi administration or networking permissions. The meter command accepts only status, on and off from Meter. Changing the APN and SIM PIN stays with Settings.

While approved, all foreground and background raw-IP traffic over cellular shares 100,000,000 bytes. Radio checks before TX submission and RX delivery. It counts failed submissions conservatively. If a datagram would exceed the final balance, Radio refuses it and shuts down the bearer. Only an automatic pause resumes on a new day. The day uses the clock city and only advances after time sync. A phone without valid network time may require Wi-Fi to reset.

Runtime writes permission, day and a ceiling to `/data/.cellmeter`. It extends the ceiling in 500,000 byte blocks when less than 125,000 bytes remain. It checks that Storage has saved the new ceiling before Radio can use it. While waiting, the previous ceiling can pause traffic. After reboot the last reservation counts as used. Revoking permission removes enforcement. Previously unmetered traffic and carrier billing are outside this counter.

The existing Fogona radio host suite tests packet boundaries and rollover. The integration tests cover permission, durable reservations and restart. The trusted UI tests cover cable touches. On hardware, use a physical tap to grant permission, check the toggle, and verify the counter with Wi-Fi disconnected and a small transfer in another app.
