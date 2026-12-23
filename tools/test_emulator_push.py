"""Exercise the install mailbox over mmap and a non-buffer memory window."""
import mmap
import struct
import threading
import time
import unittest

from emulator_push import BLOCK, push_memory


class SliceWindow:
    def __init__(self):
        self.data = bytearray(0x11000)

    def __getitem__(self, key):
        return self.data[key]

    def __setitem__(self, key, value):
        self.data[key] = value

    def flush(self):
        pass


class MailboxTest(unittest.TestCase):
    def exercise(self, memory):
        payload = bytes(range(256)) * 300
        received = []
        stopped = threading.Event()
        memory[0:8] = struct.pack('<II', 0xFFFFFFFE, 0xFFFFFFFE)

        def guest():
            while not stopped.is_set():
                serial, done = struct.unpack('<II', memory[0:8])
                if serial == done:
                    time.sleep(0.001)
                    continue
                offset, length = struct.unpack('<II', memory[16:24])
                name = memory[24:216].split(b'\0', 1)[0]
                received.append((offset, name, bytes(memory[0x1000:0x1000 + length])))
                memory[8:12] = struct.pack('<I', 0)
                memory[4:8] = struct.pack('<I', serial)

        worker = threading.Thread(target=guest, daemon=True)
        worker.start()
        progress = []
        try:
            self.assertTrue(push_memory(memory, 'data/test', payload, lambda n, total: progress.append((n, total)), first_timeout=2))
            self.assertEqual(received, [(0, b'data/test', payload[:BLOCK]), (BLOCK, b'data/test', payload[BLOCK:]), (len(payload), b'data/test', b'')])
            self.assertEqual(progress, [(BLOCK, len(payload)), (len(payload), len(payload)), (len(payload), len(payload))])
        finally:
            stopped.set()
            worker.join(2)

    def test_mmap(self):
        with mmap.mmap(-1, 0x11000) as memory:
            self.exercise(memory)

    def test_slice_window(self):
        self.exercise(SliceWindow())

    def test_busy_mailbox(self):
        memory = SliceWindow()
        memory[0:4] = struct.pack('<I', 1)
        with self.assertRaises(TimeoutError):
            push_memory(memory, 'data/test', b'test', first_timeout=0.01)
        self.assertEqual(memory[16:216], bytes(200))


if __name__ == '__main__':
    unittest.main()
