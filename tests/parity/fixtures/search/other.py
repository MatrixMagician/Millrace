#VERSION: 3
# Names no categories, and brings its own downloads.

from novaprinter import prettyPrinter


class other(object):
    name = 'Other & <Söhne>'
    url = 'http://other.example/?a=1&b=2'

    def search(self, what):
        for number in range(2):
            prettyPrinter({
                'link': f'magnet:?xt={number}', 'name': what, 'size': '-1', 'seeds': -1, 'leech': -1,
                'engine_url': self.url,
            })

    def download_torrent(self, info):
        if info.endswith('magnet'):
            print('magnet:?xt=urn:btih:1111111111111111111111111111111111111111&dn=from+a+plugin ' + info)
        elif info.endswith('one-word'):
            print('/nowhere/a.torrent')
        elif info.endswith('no-file'):
            print('/nowhere/a.torrent ' + info)
        elif info.endswith('fail'):
            raise ValueError('the fixture fails')
