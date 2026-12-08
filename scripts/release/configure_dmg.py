#!/usr/bin/env python3
"""Write and verify the Finder layout of the mounted ZenPie installer."""

import argparse
from pathlib import Path

from ds_store import DSStore
from mac_alias import Alias

BACKGROUND = 'ZenPie.app/Contents/Resources/installer-background.tiff'
WINDOW_BOUNDS = '{{160, 150}, {768, 544}}'
ICON_LOCATIONS = {'ZenPie.app': (192, 245), 'Applications': (576, 245)}


def write_layout(volume):
    # Finder resolves this alias using the mounted image's own volume and file IDs.
    alias = Alias.for_file(str(volume / BACKGROUND))
    with DSStore.open(str(volume / '.DS_Store'), 'w+') as store:
        root = store['.']
        root['vSrn'] = ('long', 1)
        root['icvl'] = (b'type', b'icnv')
        root['bwsp'] = {
            'WindowBounds': WINDOW_BOUNDS,
            'ContainerShowSidebar': False,
            'ShowSidebar': False,
            'ShowToolbar': False,
            'ShowStatusBar': False,
            'ShowPathbar': False,
            'ShowTabView': False,
        }
        root['icvp'] = {
            'viewOptionsVersion': 1,
            'backgroundType': 2,
            'backgroundColorRed': 1.0,
            'backgroundColorGreen': 1.0,
            'backgroundColorBlue': 1.0,
            'backgroundImageAlias': alias.to_bytes(),
            'arrangeBy': 'none',
            'gridOffsetX': 0.0,
            'gridOffsetY': 0.0,
            'gridSpacing': 100.0,
            'showIconPreview': False,
            'showItemInfo': False,
            'labelOnBottom': True,
            'textSize': 13.0,
            'iconSize': 128.0,
            'scrollPositionX': 0.0,
            'scrollPositionY': 0.0,
        }
        for name, position in ICON_LOCATIONS.items():
            store[name]['Iloc'] = position


def verify_layout(volume):
    with DSStore.open(str(volume / '.DS_Store'), 'r') as store:
        root = store['.']
        assert root['icvl'] == (b'type', b'icnv')
        assert root['bwsp']['WindowBounds'] == WINDOW_BOUNDS
        view = root['icvp']
        assert view['backgroundType'] == 2
        assert view['arrangeBy'] == 'none'
        assert view['iconSize'] == 128.0
        alias = Alias.from_bytes(view['backgroundImageAlias'])
        assert alias.target.posix_path == f'/{BACKGROUND}'
        assert (volume / BACKGROUND).is_file()
        for name, position in ICON_LOCATIONS.items():
            assert store[name]['Iloc'] == position, name


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('volume', type=Path)
    parser.add_argument('--verify', action='store_true')
    args = parser.parse_args()
    if args.verify:
        verify_layout(args.volume)
    else:
        write_layout(args.volume)
