// Subset of the Console Standard (https://console.spec.whatwg.org/#console-namespace).

[Exposed=*]
namespace console {
  undefined assert(optional boolean condition = false, any... data);
  undefined debug(any... data);
  undefined error(any... data);
  undefined info(any... data);
  undefined log(any... data);
  undefined warn(any... data);
};
