"""Test the public protocol with isolated sessions. Never print page data."""
from human import ask, child, binary, ExitStack

def run():
    recipe = dict(version=1, bindings={'enabled':True,'delay':20}, steps=[
        {'op':'choose','condition':{'var':'enabled'},'then':[{'op':'at','us':{'var':'delay'}}],
         'otherwise':[{'op':'at','us':10}]}])
    with ExitStack() as stack:
        p=child([binary,'--jsonl','--fixture-api'],stack)
        q=child([binary,'--jsonl'],stack)
        digest=ask(p,'compile',recipe=recipe)['result']['digest']
        assert len(digest)==64
        ask(q,'invoke','INVALID_ARTIFACT',digest=digest)
        ask(q,'compile','INVALID_ARTIFACT',recipe=recipe,digest='0'*64)
        ask(q,'compile','INVALID_ARTIFACT',recipe={**recipe,'version':2})
        ask(q,'compile','INVALID_ARTIFACT',recipe={**recipe,'bindings':{'delay':'string','enabled':True}})
        ask(q,'compile','INVALID_ARTIFACT',recipe=dict(version=1,steps=[dict(op='health')]))
        ask(q,'compile','INVALID_ARTIFACT',recipe=dict(version=1,steps=[dict(op='click',target='#send')]))
        ask(q,'compile',recipe=recipe,digest=digest)
        ask(q,'subscribe',digest=digest,event=dict(kind='deadline',afterUs=200))
        assert ask(q,'listen',digest=digest)['modelCalls']==0
        ask(q,'unsubscribe',digest=digest)
        ask(q,'listen','INVALID_ARTIFACT',digest=digest)
        ask(p,'subscribe',digest=digest,event=dict(kind='completed'))
        assert len(ask(p,'invoke',digest=digest)['reactions'])==1
        ask(p,'subscribe',digest=digest,event=dict(kind='health'))
        assert ask(p,'api',contract='fixture.health')['reactions'][0]['ok']
        assert ask(p,'revokeFixture')['result']['revoked']
        ask(p,'api','ACCESS_DENIED',contract='fixture.health')
        ask(p,'forget',digest=digest)
        ask(p,'invoke','INVALID_ARTIFACT',digest=digest)
    print('PASS version, bindings, grants, isolated artifacts, reactions and revocation')

if __name__=='__main__':
    if not __debug__:raise RuntimeError('Assertions required')
    run()
