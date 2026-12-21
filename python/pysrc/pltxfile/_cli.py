import sys

from . import _pltxfile


def main() -> None:
    sys.exit(_pltxfile.cli_main(["pltx", *sys.argv[1:]]))
