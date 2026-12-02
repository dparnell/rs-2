import re, sys
src = open(sys.argv[1]).read()
def block(name, disp):
    m = re.search(r'^  %s = %s\((\w+)\)\n(.*?)^  end;' % (name, 'interface'), src, re.S | re.M) if not disp else \
        re.search(r'^  %s = dispinterface\n(.*?)^  end;' % name, src, re.S | re.M)
    return m
ifaces = ['IXMLDOMNode','IXMLDOMDocument','IXMLDOMElement','IXMLDOMAttribute','IXMLDOMCharacterData','IXMLDOMText',
          'IXMLDOMProcessingInstruction','IXMLDOMDocumentType','IXMLDOMNotation','IXMLDOMEntity',
          'IXMLDOMNodeList','IXMLDOMNamedNodeMap','IXMLDOMParseError','IXMLDOMImplementation','IXMLHttpRequest']
def ty(t):
    t = t.strip()
    if t == 'WideString': return 'B'
    if t == 'OleVariant': return 'V'
    if t in ('Integer', 'DOMNodeType'): return 'I'
    if t == 'WordBool': return 'Z'
    if t.startswith('I'): return 'N'
    raise Exception(t)
base_slots = {'IDispatch': 7}
methods = {}
for i in ifaces:
    m = block(i, False)
    parent, body = m.group(1), m.group(2)
    slot = base_slots[parent]
    ms = []
    for line in re.sub(r'\n\s+(?=[A-Za-z_]+:|bstr|var)', ' ', body).splitlines():
        line = line.strip()
        mm = re.match(r'(function|procedure)\s+(\w+)\s*(\((.*?)\))?\s*(:\s*(\w+))?;', line)
        if not mm: continue
        name, params, ret = mm.group(2), mm.group(4) or '', mm.group(6)
        ps = ''
        for p in [p for p in params.split(';') if p.strip()]:
            names, t = p.split(':')
            n = len(names.replace('const','').split(','))
            ps += ty(t) * n
        ms.append((name, slot, ps, ty(ret) if ret else ''))
        slot += 1
    base_slots[i] = slot
    methods[i] = (parent, ms)
out = []
for i in ifaces:
    d = block(i + 'Disp', True).group(1)
    ids = {}
    for line in d.splitlines():
        mm = re.search(r'(property|function|procedure)\s+(\w+).*dispid (-?\d+);', line)
        if mm: ids[mm.group(2).lower()] = int(mm.group(3))
    ids.setdefault('open', 1)
    ents = []
    chain = []
    j = i
    while j in methods:
        chain.append(j); j = methods[j][0]
    for k in chain:
        for (name, slot, ps, ret) in methods[k][1]:
            kind = 'M'
            n = name
            if name.startswith('Get_'): kind, n = 'G', name[4:]
            elif name.startswith('Set_'): kind, n = 'P', name[4:]
            key = n.lower().rstrip('_')
            if key == 'implementation': key = 'implementation_'
            did = ids.get(key, ids.get(n.lower()))
            if did is None:
                print('no dispid', i, name, file=sys.stderr); continue
            pub = n.rstrip('_') if n != '_newEnum' else '_newEnum'
            ents.append('    E("%s", %d, b\'%s\', %d, b"%s", b"%s"),' % (pub, did, kind, slot, ps, ret))
    out.append('pub static %s: &[E] = &[\n%s\n];\n' % (re.sub(r'(?<!^)(?=[A-Z])', '_', i[1:]).upper().replace('X_M_L_D_O_M','DOM').replace('X_M_L_HTTP','HTTP'), '\n'.join(ents)))
print('''//! Generated from MSXML's type library (as Delphi 7's msxml.pas imports
//! it): each interface's members, their DISPIDs, vtable slots, argument
//! and result types (B BSTR, V VARIANT, I long, Z VARIANT_BOOL, N an
//! interface). Kinds: G property get, P property put, M method.

pub struct E(pub &'static str, pub i32, pub u8, pub usize, pub &'static [u8], pub &'static [u8]);
''')
print('\n'.join(out))
