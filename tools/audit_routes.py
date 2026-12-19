"""Compare literal frontend resources with the local Swagger snapshots, without PyYAML."""
from pathlib import Path
import re
root = Path(__file__).resolve().parents[1]
sw = root.parent / 'official' / 'swaggers' / 'blockscout'

def normalize(s):
    return re.sub(r'\{[^/{}]+\}|:[\w_]+', '{}', s.rstrip('/'))

def spec(snapshot):
    raw = (sw / snapshot / 'all/swagger.yaml').read_text()
    return {normalize(path): set(re.findall(r'^    (get|post|put|delete|patch):', chunk, re.M))
            for path, chunk in re.findall(r'^  (/[^\n]+):\n(.*?)(?=^  /|\Z)',raw,re.M|re.S)}

def ui_paths():
    for f in sorted((root/'frontend/src/api/resources/services/core').glob('*.ts')):
        for path in re.findall(r"""path:\s*['"](/api/[^'"]+)""", f.read_text()):
            if '{/:' in path:
                yield normalize(path.split('{')[0])
                path=path.replace('{/', '/').replace('}','')
            yield normalize(path)

if __name__=='__main__':
    paths=set(ui_paths())
    for version in ['master','12.2.0','dev']:
        docs=spec(version)
        print(version, 'Swagger',len(docs),'Frontend',len(paths),'matched',len(paths&docs.keys()),'missing',len(paths-docs.keys()))
        for prefix in ['/api/v2/','/api/account/']:
            selected={p for p in paths if p.startswith(prefix)}
            print(prefix,len(selected),len(selected & docs.keys()))
        if version=='master':
            for p in sorted(paths-docs.keys()):
                print('  ',p)
