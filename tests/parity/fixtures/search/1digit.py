# VERSION: 1.0
# XML does not allow this name, and the search engine describes itself in XML.

class Digit:
    name = 'Starts with a digit'
    url = 'http://digit.example'

    def search(self, what):
        pass


globals()['1digit'] = Digit
