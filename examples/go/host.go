package main

import view "github.com/TonhoStudios/lumen/sdk/go"

func main() {
	v, err := view.Open("")
	if err != nil {
		panic(err)
	}
	defer v.Close()
	if err = v.LoadHTML("<title>Go</title>"); err != nil {
		panic(err)
	}
	title, err := v.Command("title")
	if err != nil || string(title) != "Go" {
		panic("unexpected title")
	}
}
