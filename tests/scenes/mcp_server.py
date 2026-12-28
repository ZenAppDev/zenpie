"""An MCP server on this machine with two tools, for the extension scenario. Speaks over stdin and stdout."""
import json, sys

TOOLS = [{'name': n, 'description': d, 'inputSchema': {'type': 'object', 'properties': {}}}
         for n, d in (('look_up_word', 'Look up a word'), ('list_words', 'List all words'))]

for line in sys.stdin:
    ask = json.loads(line)
    if 'id' not in ask:
        continue
    answer = {
        'initialize': {'protocolVersion': ask.get('params', {}).get('protocolVersion', '2025-06-18'), 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'words', 'version': '1.0'}},
        'tools/list': {'tools': TOOLS},
        'tools/call': {'content': [{'type': 'text', 'text': 'ok'}]},
    }.get(ask['method'], {})
    print(json.dumps({'jsonrpc': '2.0', 'id': ask['id'], 'result': answer}), flush=True)
