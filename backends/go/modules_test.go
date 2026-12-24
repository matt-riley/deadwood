package main

import (
	"context"
	"path/filepath"
	"testing"
)

func TestModulesSharingAPathKeepTheirOwnPublicAPI(t *testing.T) {
	root := fixture(t, map[string]string{
		"app/go.mod": "module example.test/same\ngo 1.26\n", "app/main.go": "package main\nfunc main(){}\n",
		"lib/go.mod": "module example.test/same\ngo 1.26\n", "lib/api/api.go": "package api\nfunc Public(){}\nfunc dead(){}\n"})
	g := analyze(context.Background(), Request{Root: root, Dirs: []string{filepath.Join(root, "app"), filepath.Join(root, "lib")}})
	if !g.Complete {
		t.Fatalf("%+v", g.Diagnostics)
	}
	check(t, g, map[string]bool{"Public": true, "dead": false})
}

// A module can require a published copy of a module that is also in the repository.
func TestUsesOfAnotherCopyCountForTheModuleInTheRepository(t *testing.T) {
	source := "package lib\ntype T struct{}\nfunc (T) Run(){}\nfunc (T) Dead(){}\nfunc Used(){}\nfunc Unused(){}\n"
	copied := fixture(t, map[string]string{"go.mod": "module example.test/lib\ngo 1.26\n", "lib.go": "// Published earlier.\n" + source})
	root := fixture(t, map[string]string{
		"app/go.mod":  "module example.test/app\ngo 1.26\nrequire example.test/lib v0.0.0\nreplace example.test/lib => " + copied + "\n",
		"app/main.go": "package main\nimport \"example.test/lib\"\nfunc main(){lib.Used();lib.T{}.Run()}\n",
		"lib/go.mod":  "module example.test/lib\ngo 1.26\n", "lib/lib.go": source})
	g := analyze(context.Background(), Request{Root: root, Dirs: []string{filepath.Join(root, "app"), filepath.Join(root, "lib")}, CheckExports: true})
	if !g.Complete {
		t.Fatalf("%+v", g.Diagnostics)
	}
	check(t, g, map[string]bool{"Used": true, "T": true, "T.Run": true, "T.Dead": false, "Unused": false})
}
