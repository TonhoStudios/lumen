// Tree walkers and node iterators with a filter (DOM Standard, "Traversal").
//
// Without a filter, `createTreeWalker` and `createNodeIterator` are native and only
// `whatToShow` selects nodes. With one, the objects below follow the standard's algorithms:
// the filter can accept, skip (visit the children) or reject (skip the whole subtree) a node.
(function (global) {
  "use strict";
  var ACCEPT = 1, REJECT = 2, SKIP = 3;
  var page = global.document;
  var nativeWalker = page.createTreeWalker;
  var nativeIterator = page.createNodeIterator;

  var hasFilter = function (filter) { return filter !== null && filter !== undefined; };
  var showOf = function (show) { return show === undefined ? 0xFFFFFFFF : show >>> 0; };

  // Runs the filter on `node` once `whatToShow` lets it through.
  var filterNode = function (state, node) {
    if (state.active) throw new DOMException("The filter is already running.", "InvalidStateError");
    var bit = 1 << (node.nodeType - 1);
    if (!(state.whatToShow & bit)) return SKIP;
    state.active = true;
    try {
      var filter = state.filter;
      var result = typeof filter === "function" ? filter(node) : filter.acceptNode(node);
      return Number(result);
    } finally {
      state.active = false;
    }
  };

  var traverseChildren = function (walker, first) {
    var node = first ? walker.currentNode.firstChild : walker.currentNode.lastChild;
    while (node) {
      var result = filterNode(walker, node);
      if (result === ACCEPT) { walker.currentNode = node; return node; }
      if (result === SKIP) {
        var child = first ? node.firstChild : node.lastChild;
        if (child) { node = child; continue; }
      }
      while (node) {
        var sibling = first ? node.nextSibling : node.previousSibling;
        if (sibling) { node = sibling; break; }
        var parent = node.parentNode;
        if (!parent || parent === walker.root || parent === walker.currentNode) return null;
        node = parent;
      }
    }
    return null;
  };

  var traverseSiblings = function (walker, next) {
    var node = walker.currentNode;
    if (node === walker.root) return null;
    for (;;) {
      var sibling = next ? node.nextSibling : node.previousSibling;
      while (sibling) {
        node = sibling;
        var result = filterNode(walker, node);
        if (result === ACCEPT) { walker.currentNode = node; return node; }
        sibling = next ? node.firstChild : node.lastChild;
        if (result === REJECT || !sibling) sibling = next ? node.nextSibling : node.previousSibling;
      }
      node = node.parentNode;
      if (!node || node === walker.root) return null;
      if (filterNode(walker, node) === ACCEPT) return null;
    }
  };

  class FilteredTreeWalker {
    constructor(root, show, filter) {
      Object.defineProperties(this, {
        root: { value: root, enumerable: true },
        whatToShow: { value: show, enumerable: true },
        filter: { value: filter, enumerable: true },
        active: { value: false, writable: true }
      });
      this.currentNode = root;
    }
    parentNode() {
      var node = this.currentNode;
      while (node && node !== this.root) {
        node = node.parentNode;
        if (node && filterNode(this, node) === ACCEPT) { this.currentNode = node; return node; }
      }
      return null;
    }
    firstChild() { return traverseChildren(this, true); }
    lastChild() { return traverseChildren(this, false); }
    nextSibling() { return traverseSiblings(this, true); }
    previousSibling() { return traverseSiblings(this, false); }
    previousNode() {
      var node = this.currentNode;
      while (node !== this.root) {
        var sibling = node.previousSibling;
        while (sibling) {
          node = sibling;
          var result = filterNode(this, node);
          while (result !== REJECT && node.lastChild) {
            node = node.lastChild;
            result = filterNode(this, node);
          }
          if (result === ACCEPT) { this.currentNode = node; return node; }
          sibling = node.previousSibling;
        }
        if (node === this.root || !node.parentNode) return null;
        node = node.parentNode;
        if (filterNode(this, node) === ACCEPT) { this.currentNode = node; return node; }
      }
      return null;
    }
    nextNode() {
      var node = this.currentNode, result = ACCEPT;
      for (;;) {
        while (result !== REJECT && node.firstChild) {
          node = node.firstChild;
          result = filterNode(this, node);
          if (result === ACCEPT) { this.currentNode = node; return node; }
        }
        var sibling = null, temporary = node;
        while (temporary) {
          if (temporary === this.root) return null;
          sibling = temporary.nextSibling;
          if (sibling) { node = sibling; break; }
          temporary = temporary.parentNode;
        }
        if (!sibling) return null;
        result = filterNode(this, node);
        if (result === ACCEPT) { this.currentNode = node; return node; }
      }
    }
  }

  // The node after `node` in tree order, within `root`.
  var following = function (node, root) {
    if (node.firstChild) return node.firstChild;
    while (node) {
      if (node === root) return null;
      if (node.nextSibling) return node.nextSibling;
      node = node.parentNode;
    }
    return null;
  };

  // The node before `node` in tree order, within `root`.
  var preceding = function (node, root) {
    if (node === root) return null;
    var sibling = node.previousSibling;
    if (!sibling) return node.parentNode;
    while (sibling.lastChild) sibling = sibling.lastChild;
    return sibling;
  };

  class FilteredNodeIterator {
    constructor(root, show, filter) {
      Object.defineProperties(this, {
        root: { value: root, enumerable: true },
        whatToShow: { value: show, enumerable: true },
        filter: { value: filter, enumerable: true },
        active: { value: false, writable: true },
        referenceNode: { value: root, writable: true, enumerable: true },
        pointerBeforeReferenceNode: { value: true, writable: true, enumerable: true }
      });
    }
    traverse(next) {
      var node = this.referenceNode, before = this.pointerBeforeReferenceNode;
      for (;;) {
        if (next) {
          if (!before) { node = following(node, this.root); if (!node) return null; } else before = false;
        } else if (before) {
          node = preceding(node, this.root); if (!node) return null;
        } else before = true;
        if (filterNode(this, node) === ACCEPT) break;
      }
      this.referenceNode = node;
      this.pointerBeforeReferenceNode = before;
      return node;
    }
    nextNode() { return this.traverse(true); }
    previousNode() { return this.traverse(false); }
    detach() {}
  }
  Object.defineProperty(FilteredNodeIterator.prototype, "traverse", { enumerable: false });

  if (global.TreeWalker) Object.setPrototypeOf(FilteredTreeWalker.prototype, global.TreeWalker.prototype);
  if (global.NodeIterator) Object.setPrototypeOf(FilteredNodeIterator.prototype, global.NodeIterator.prototype);

  page.createTreeWalker = function (root, show, filter) {
    if (!hasFilter(filter)) return nativeWalker.apply(this, arguments);
    return new FilteredTreeWalker(root, showOf(show), filter);
  };
  page.createNodeIterator = function (root, show, filter) {
    if (!hasFilter(filter)) return nativeIterator.apply(this, arguments);
    return new FilteredNodeIterator(root, showOf(show), filter);
  };
})(globalThis);
