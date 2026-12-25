"""The list of platforms."""
import json

from pipeline.common import *


def list_platforms():
    data = json.loads((ROOT / 'platforms.json').read_text('utf-8'))['platforms']
    print(f"{'ID':<11} {'Platform':<38} {'Strategy':<34} Extensions")
    print('-' * 104)
    for p in data:
        print(f"{p['id']:<11} {p['name']:<38} {p['strategy']:<34} {', '.join(p['extensions'])}")
