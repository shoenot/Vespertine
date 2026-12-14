#include <iostream>
#include <thread>
int main() {
    std::thread t([] { std::cout << "hello from a thread\n"; });
    t.join();
}
