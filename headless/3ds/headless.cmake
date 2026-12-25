# Azahar's own CMakeLists.txt reads this file right after its project() line, because build.py says so with CMAKE_PROJECT_citra_INCLUDE.
# The rest must wait until Azahar has named all its parts.
cmake_language(EVAL CODE "cmake_language(DEFER CALL include [[${CMAKE_CURRENT_LIST_DIR}/target.cmake]])")
