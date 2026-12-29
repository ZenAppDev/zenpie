"""No network: the list of vendors cannot be loaded, and the window says so."""
from drive import Window, until

with Window() as w:
    until(lambda: w.there('@nav:prov'), 15)
    w.film()
    w.part('retry', '断网时添加供应商', '提示无法加载，可重试')
    w.go('@nav:prov')
    w.go('@addprov', 1)
    took = until(lambda: w.there('=重试'), 20)
    w.check('without a network it says so and offers to try again', took is not None, f'{took} ms')
    w.shot('1-offline')
    w.go('=重试', 0)
    took = until(lambda: w.there('=重试'), 20)
    w.check('trying again ends in an answer too', took is not None, f'{took} ms')
