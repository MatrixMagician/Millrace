# VERSION: 1.2
# A search plugin that asks no server. What it does depends on the pattern.

import os
import time

from novaprinter import prettyPrinter


class fixture:
    name = 'Fixture Search'
    url = 'http://fixture.example'
    supported_categories = {'all': '0', 'tv': '1', 'books': '2', 'anime': '3'}

    def search(self, what, cat='all'):
        if what == 'fail':
            raise ValueError('the fixture fails')
        if what == 'raw':
            self.raw()
        elif what == 'environment':
            for name in ('http_proxy', 'https_proxy', 'qbt_socks_proxy'):
                self.result(f'{name} is {os.environ.get(name)}', 1)
        elif what == 'slow':
            self.result('before the wait', 1)
            time.sleep(60)
            self.result('after the wait', 2)
        elif what != 'none':
            for number in range(1, 6):
                self.result(f'{number}: {what} in {cat}', number)

    def result(self, name, number):
        prettyPrinter({
            'link': f'http://fixture.example/{number}.torrent',
            'name': name,
            'size': f'{number}.5 MB',
            'seeds': number * 10,
            'leech': number,
            'engine_url': self.url,
            'desc_link': f'http://fixture.example/{number}',
            'pub_date': 1700000000 + number,
        })

    def raw(self):
        lines = (
            b'http://a/1|no optional fields|1|2|3|http://fixture.example',
            b'http://a/2|too few fields|1|2|3',
            b'http://a/3|an empty description|1|2|3|http://fixture.example||1700000000',
            b'http://a/4|empty numbers||||http://fixture.example|http://a/d|1700000000',
            b' http://a/5 | spaces | 10 | 20 | 30 | http://fixture.example | http://a/d | 1700000000 ',
            b'http://a/6|not numbers|x|y|z|http://fixture.example|http://a/d|soon',
            b'http://a/7|negative numbers|-5|-6|-7|http://fixture.example|http://a/d|-8',
            b'http://a/8|the date is 0|+5|+6|+7|http://fixture.example|http://a/d|0',
            b'http://a/9|unknown engine|1|2|3|http://other.example|http://a/d|1700000000|more|fields',
            b'http://a/10|%C3%A9%20%e4%b8%ad+%7C|1|2|3|http://fixture.example|http://a/%C3%A9|1700000000',
            b'http://a/11|50%zz 100% %4|1|2|3|http://fixture.example|http://a/d|1700000000',
            b'http://a/12|\xc3\xa9|9223372036854775807|9223372036854775807|9223372036854775808|http://fixture.example',
            b'http://a/13|windows|1|2|3|http://fixture.example|http://a/d|1700000000\r',
            b'http://a/14|1.5|1.5|2.5|1e3|http://fixture.example|http://a/d|1.7e9',
            b'',
            b'||||||||',
            b'http://a/15|%41%4|1|2|3|http://fixture.example',
            b'http://a/16|%4142%41|1|2|3|http://fixture.example',
        )
        os.write(1, b'\n'.join(lines) + b'\n')
        os.write(1, b'http://a/17|two writes|1|2|')
        time.sleep(0.3)
        os.write(1, b'3|http://fixture.example\nhttp://a/18|no line end|1|2|3|http://fixture.example')
