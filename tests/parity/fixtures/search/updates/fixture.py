# VERSION: 2.0

class fixture:
    name = 'Fixture Search (from the index)'
    url = 'http://fixture.example/updates'
    supported_categories = {'all': '0', 'games': '1'}

    def search(self, what, cat='all'):
        pass
