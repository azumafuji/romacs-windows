;;; romacs-agent-gnosis-library-tests.el --- The gnosis_library MCP tool -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The tool against stand-ins for the catalog, index and citation
;; libraries, so it is tested by itself: each test binds `features' to
;; claim them loaded and replaces their functions.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-agent-rows)
(require 'romacs-agent-gnosis-library)

(defconst romacs-agent-gnosis-library-tests--sources
  '((:id "a1" :file "/lib/anatomy.pdf" :title "Gray's Anatomy" :author "Gray" :year 2020
     :tags ("Anatomy" "exam-1") :node-file "/notes/anatomy.org" :extra "dropped")
    (:id "p2" :file "/lib/physio.pdf" :title "Medical Physiology" :tags ("physiology"))
    (:id "a3" :file "/lib/atlas.pdf" :title "Atlas of Anatomy" :tags ("anatomy")))
  "Catalog the stand-in `gnosis-library-sources' answers.")

(defvar romacs-agent-gnosis-library-tests--calls nil
  "Calls the stand-ins received, newest first, as (FUNCTION . ARGS).")

(defun romacs-agent-gnosis-library-tests--source (id)
  "Answer the stand-in catalog's source ID, counting the call."
  (push (list 'source id) romacs-agent-gnosis-library-tests--calls)
  (seq-find (lambda (s) (equal (plist-get s :id) id)) romacs-agent-gnosis-library-tests--sources))

(defmacro romacs-agent-gnosis-library-tests--with-library (&rest body)
  "Run BODY with stand-ins for the Gnosis library, its index and citations."
  (declare (indent 0))
  `(let ((features (append '(gnosis-library gnosis-library-index gnosis-library-cite) features))
         (romacs-agent-gnosis-library-tests--calls nil))
     (cl-letf (((symbol-function 'gnosis-library-sources)
                (lambda () romacs-agent-gnosis-library-tests--sources))
               ((symbol-function 'gnosis-library-source) #'romacs-agent-gnosis-library-tests--source)
               ((symbol-function 'gnosis-library-index-statuses)
                (lambda (sources)
                  (let ((table (make-hash-table :test #'equal)))
                    (dolist (s sources table)
                      (puthash (plist-get s :id) (if (equal (plist-get s :id) "a3") 'failed 'ready) table)))))
               ((symbol-function 'gnosis-library-index-status)
                (lambda (id) (if (member (list 'index id) romacs-agent-gnosis-library-tests--calls) 'pending 'unindexed)))
               ((symbol-function 'gnosis-library-index-error)
                (lambda (id) (format "no text layer in %s" id)))
               ((symbol-function 'gnosis-library-index)
                (lambda (id) (push (list 'index id) romacs-agent-gnosis-library-tests--calls) nil))
               ((symbol-function 'gnosis-library-search)
                (lambda (text &optional ids limit)
                  (push (list 'search text ids limit) romacs-agent-gnosis-library-tests--calls)
                  (list (list :id "a1" :page 12 :snippet "the brachial plexus" :label "x")
                        (list :id "a1" :page 40 :snippet "plexus again" :label nil)
                        (list :id "p2" :page 3 :snippet "plexus physiology" :label "3"))))
               ((symbol-function 'gnosis-library-citation)
                (lambda (id page) (format "[[gnosis-library:%s::%d][p. %d]]" id page page)))
               ((symbol-function 'gnosis-library-backlinks)
                (lambda (_id) (list :nodes '("n1" "n2") :themata '(7 123456789012345678)))))
       ,@body)))

(defun romacs-agent-gnosis-library-tests--call (&rest pairs)
  "Invoke `gnosis_library' with argument PAIRS and return its decoded JSON plist."
  (let* ((tool (alist-get "gnosis_library" romacs-mcp-tools nil nil #'equal))
         (args (apply #'romacs-mcp--object pairs)))
    (should tool)
    (romacs-mcp--arguments (plist-get tool :schema) args)
    (json-parse-string (funcall (plist-get tool :handler) args)
                       :object-type 'plist :array-type 'list :false-object :false :null-object nil)))

(ert-deftest romacs-agent-gnosis-library-list-filters-and-batches-status ()
  "Listing filters by tag and title, ignoring case, and asks statuses at once."
  (romacs-agent-gnosis-library-tests--with-library
    (cl-letf (((symbol-function 'gnosis-library-index-status)
               (lambda (id) (error "Per-source status asked for %s" id))))
      (let* ((all (romacs-agent-gnosis-library-tests--call "action" "list"))
             (anatomy (romacs-agent-gnosis-library-tests--call "action" "list" "tag" "anatomy"))
             (atlas (romacs-agent-gnosis-library-tests--call "action" "list" "tag" "ANATOMY" "title" "atlas"))
             (one (romacs-agent-gnosis-library-tests--call "action" "list" "limit" 1))
             (gray (car (plist-get anatomy :sources))))
        (should (= 3 (plist-get all :total)))
        (should (equal '("a1" "a3") (mapcar (lambda (s) (plist-get s :id)) (plist-get anatomy :sources))))
        (should (equal '("a3") (mapcar (lambda (s) (plist-get s :id)) (plist-get atlas :sources))))
        (should (= 3 (plist-get one :total)))
        (should (= 1 (length (plist-get one :sources))))
        (should (equal gray '(:id "a1" :title "Gray's Anatomy" :author "Gray" :year 2020
                              :tags ("Anatomy" "exam-1") :file "/lib/anatomy.pdf"
                              :node-file "/notes/anatomy.org" :status "ready")))
        (should (equal (cadr (plist-get anatomy :sources))
                       '(:id "a3" :title "Atlas of Anatomy" :tags ("anatomy") :file "/lib/atlas.pdf"
                         :status "failed" :error "no text layer in a3")))))))

(ert-deftest romacs-agent-gnosis-library-source-and-index ()
  "A source answers its fields, status and backlinks; index queues it."
  (romacs-agent-gnosis-library-tests--with-library
    (let ((source (romacs-agent-gnosis-library-tests--call "action" "source" "id" "p2")))
      (should (equal source '(:id "p2" :title "Medical Physiology" :tags ("physiology")
                              :file "/lib/physio.pdf" :status "unindexed"
                              :backlinks (:nodes ("n1" "n2") :themata ("7" "123456789012345678"))))))
    (should (equal (romacs-agent-gnosis-library-tests--call "action" "index" "id" "p2")
                   '(:id "p2" :status "pending")))
    (should (member '(index "p2") romacs-agent-gnosis-library-tests--calls))
    (should-error (romacs-agent-gnosis-library-tests--call "action" "source" "id" "nope") :type 'user-error)
    (should-error (romacs-agent-gnosis-library-tests--call "action" "source" "id" " ") :type 'user-error)
    (should-error (romacs-agent-gnosis-library-tests--call "action" "index" "id" "") :type 'user-error)
    (should-error (romacs-agent-gnosis-library-tests--call "action" "index" "id" "nope") :type 'user-error)
    (should-not (member '(index "nope") romacs-agent-gnosis-library-tests--calls))))

(ert-deftest romacs-agent-gnosis-library-search-hits ()
  "Search passes its scope on and gives each hit its file, label and citation."
  (romacs-agent-gnosis-library-tests--with-library
    (let* ((result (romacs-agent-gnosis-library-tests--call
                    "action" "search" "text" "plexus" "ids" ["a1" "p2"] "limit" 5))
           (hits (plist-get result :hits)))
      (should (member '(search "plexus" ("a1" "p2") 5) romacs-agent-gnosis-library-tests--calls))
      (should (= 3 (plist-get result :total)))
      (should (equal (car hits) '(:id "a1" :page 12 :label "x" :file "/lib/anatomy.pdf"
                                  :citation "[[gnosis-library:a1::12][p. 12]]" :snippet "the brachial plexus")))
      (should (null (plist-get (cadr hits) :label)))
      (should (equal "/lib/physio.pdf" (plist-get (nth 2 hits) :file)))
      (should (= 1 (cl-count '(source "a1") romacs-agent-gnosis-library-tests--calls :test #'equal))))
    (romacs-agent-gnosis-library-tests--call "action" "search" "text" "plexus")
    (should (member '(search "plexus" nil 20) romacs-agent-gnosis-library-tests--calls))
    (setq romacs-agent-gnosis-library-tests--calls nil)
    (should (equal (romacs-agent-gnosis-library-tests--call "action" "search" "text" "plexus" "ids" [])
                   '(:total 0 :hits nil)))
    (should-not (assq 'search romacs-agent-gnosis-library-tests--calls))
    (should-error (romacs-agent-gnosis-library-tests--call "action" "search" "text" "  ") :type 'user-error)
    (should-error (romacs-agent-gnosis-library-tests--call "action" "search" "text" "x" "ids" [1]) :type 'user-error)
    (should-error (romacs-agent-gnosis-library-tests--call "action" "search" "text" "x" "tag" "a") :type 'user-error)))

(ert-deftest romacs-agent-gnosis-library-missing-library-refused ()
  "Without the library, the tool refuses plainly instead of failing to load."
  (should-error (romacs-agent-gnosis-library--need 'gnosis-library 'romacs-agent-gnosis-library-tests-absent)
                :type 'user-error))

(ert-deftest romacs-agent-gnosis-library-rows ()
  "Chat rows name the action and query and list hits or sources."
  (let ((renderer (gethash "gnosis_library" romacs-agent-rows))
        (input (romacs-mcp--object "action" "search" "text" "plexus")))
    (should renderer)
    (should (string-match-p "gnosis library.*search.*plexus"
                            (substring-no-properties (funcall (plist-get renderer :row) input))))
    (should (string-match-p "3 hits"
                            (substring-no-properties
                             (funcall (plist-get renderer :ended) input
                                      "{\"total\":3,\"hits\":[{},{},{}]}"))))
    (should (equal "a1 p.xii  the plexus\np2 p.3  more"
                   (funcall (plist-get renderer :body) input
                            "{\"hits\":[{\"id\":\"a1\",\"page\":12,\"label\":\"xii\",\"snippet\":\"the plexus\"},\
{\"id\":\"p2\",\"page\":3,\"label\":null,\"snippet\":\"more\"}]}")))
    (should (equal "Gray's Anatomy\nAtlas"
                   (funcall (plist-get renderer :body) input
                            "{\"sources\":[{\"title\":\"Gray's Anatomy\"},{\"title\":\"Atlas\"}]}")))))

;;; romacs-agent-gnosis-library-tests.el ends here
