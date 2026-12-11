    auto eig = pf_eigen(x, y);
    float2 axis = eig.axis;
    float major2 = eig.major2;
    float area = eig.area;
