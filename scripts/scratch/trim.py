import sys,re
text=open(sys.argv[1]).read().split('\n'); how=set(sys.argv[3].split(','))
if 'onone' in how: text[2]=text[2].replace(' -O ',' -Onone ')
if 'nolink' in how: pass
out=[]; i=0
def block(i):
    # the lines of the declaration at i: to its closing brace at the same depth
    d=text[i]
    if not d.rstrip().endswith('{'): return i+1
    ind=re.match(' *',d).group(0); j=i+1
    while text[j]!=ind+'}': j+=1
    return j+1
def drop(l):
    s=l.strip()
    if 'init' in how and re.match(r'(public )?init(<[^>]*>)?\(leadingTrivia: ',s): return 1
    if 'unex' in how and re.match(r'public var unexpected\w+: ',s): return 1
    if 'rewriter' in how and re.match(r'(open|public) class (SyntaxRewriter|SyntaxAnyVisitor)\b',s): return 1
    if 'cast' in how and re.match(r'public func (`is`|`as`|cast)\(_ syntaxType: ',s): return 1
    if 'struct' in how and re.match(r'public static var structure: ',s): return 1
    return 0
while i<len(text):
    l=text[i]
    if re.match(r'\s*@available\(.*deprecated.*\)$',l) and 'dep' in how:
        j=i+1
        while (text[j].strip().startswith('@') or text[j].strip().startswith('#')) and text[j].endswith(')') and ' func ' not in text[j]: j+=1
        i=block(j); continue
    if drop(l):
        while out and re.match(r'\s*@(available\(.*\)|_disfavoredOverload|inlinable|discardableResult)$',out[-1]): out.pop()
        i=block(i); continue
    out.append(l); i+=1
open(sys.argv[2],'w').write('\n'.join(out)); print(sys.argv[3],len(text),'->',len(out),'lines',len('\n'.join(out)),'bytes')
