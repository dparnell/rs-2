// Hello: a text program with a few goroutines.
package main

import (
	"fmt"
	"runtime"
	"sync"
)

func main() {
	var sum int
	var mu sync.Mutex
	var wg sync.WaitGroup
	for i := range 101 {
		wg.Go(func() {
			mu.Lock()
			defer mu.Unlock()
			sum += i
		})
	}
	wg.Wait()
	fmt.Printf("Hello from Go, %s/%s: %d\n", runtime.GOOS, runtime.GOARCH, sum)
}
