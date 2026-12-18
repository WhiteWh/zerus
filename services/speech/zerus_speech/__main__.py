import argparse
import logging
import os
import signal
from pathlib import Path
import threading

from .config import default_config, load


def main():
    parser = argparse.ArgumentParser(description="Private Zerus speech host service")
    parser.add_argument("--config", type=Path, default=default_config())
    parser.add_argument("--test-mode", action="store_true", help=argparse.SUPPRESS)
    if os.name == "nt":
        parser.add_argument("--exit-on-eof", action="store_true", help="Exit when the supervising process closes stdin")
        parser.add_argument("--windows-hgs", required=True, type=Path,
                            help="Absolute path of the matching local hgs.exe")
    args = parser.parse_args()
    os.umask(0o077)
    logging.basicConfig(level=logging.INFO)
    if os.name == "nt":
        from .windows import serve
        return serve(args.config, args.windows_hgs, args.test_mode, args.exit_on_eof)
    from .service import Server
    with Server(load(args.config), test_mode=args.test_mode) as server:
        def stop(_number, _frame):
            threading.Thread(target=server.shutdown, daemon=True).start()
        signal.signal(signal.SIGTERM, stop)
        signal.signal(signal.SIGINT, stop)
        server.serve_forever(poll_interval=0.2)


if __name__ == "__main__":
    main()
